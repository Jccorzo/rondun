//! The repository files that let a tool's cloud sandbox report to rondun (plan 05, sections
//! 2, 4.4 and 7: `rondun connect --cloud <tool>`). Pure functions of the files' current
//! text: what connect writes, what disconnect removes, and whether a cloud is connected. The
//! command reads and writes the files; nothing here touches the disk.
//!
//! | Cloud | Its own files | Shared |
//! |---|---|---|
//! | Claude Code | `.claude/settings.json` hooks | `install.sh`, `hook.sh` |
//! | Grok Build (`cursor`) | `.cursor/hooks.json`, `.cursor/environment.json` install | `install.sh`, `hook.sh` |
//! | Codex Cloud | a section in `AGENTS.md` | `install.sh` |
//! | Antigravity Remote Agents | `.agents/environment.json` install, a section in `AGENTS.md` | `install.sh` |
//!
//! The shared files live in `.rondun/cloud/`. Whether a cloud is connected is never stored:
//! it is read from its own files each time, and a shared file goes only when no cloud that uses
//! it is still connected.
//!
//! Every file is either wholly ours or holds one piece of ours:
//!
//! - Whole files (the scripts, and a JSON file that didn't exist) are created with fixed bytes
//!   and deleted on disconnect only while they still hold exactly those bytes. The scripts carry
//!   a header saying edits are replaced, so connect rewrites them and disconnect deletes them.
//! - A JSON file that already exists isn't merged here: the step says what to add by hand.
//!   Merging into a person's JSON is the settings writer's insert-as-text engine; it takes over
//!   these files when it lands (docs/open-questions.md).
//! - `AGENTS.md` gets a section between two marker comments, appended after a blank line (or put
//!   first, in a file that doesn't end with a line break), in the file's own line endings.
//!   Disconnect removes exactly those bytes, so the file is what it was, byte for byte.
//!
//! The same inputs always give the same bytes: no time, no machine name, no random value.

use release::ReleasePlaces;
use rules::ClosedList;
use rules::session::Agent;

const INSTALL_TEMPLATE: &str = include_str!("cloud/install.sh");
const HOOK_TEMPLATE: &str = include_str!("cloud/hook.sh");

/// The shared scripts' paths in the repository.
pub const INSTALL_PATH: &str = ".rondun/cloud/install.sh";
pub const HOOK_PATH: &str = ".rondun/cloud/hook.sh";

/// The first line of every script we write, which says it is ours.
const SCRIPT_MARK: &str = "#!/bin/sh\n# rondun cloud ";

/// The release a repository's install script pins: a version and the SHA-256 of each Linux
/// build. Cloud sandboxes are Linux, so only the two `musl` builds are pinned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pin {
    pub version: String,
    pub sha256_x86_64: String,
    pub sha256_aarch64: String,
}

impl Pin {
    /// The pin for `version` from that release's `SHA256SUMS`; `None` unless both Linux builds
    /// are in it with a well-formed SHA-256.
    pub fn from_sums(version: &str, sums: &str) -> Option<Pin> {
        let parts: Vec<&str> = version.split('.').collect();
        let numeric = |p: &&str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
        if parts.len() != 3 || !parts.iter().all(numeric) {
            return None;
        }
        let sum = |target: &str| {
            let file = format!("rondun-{target}.tar.gz");
            sums.lines().find_map(|line| {
                let (hash, name) = line
                    .trim_end_matches('\r')
                    .split_once(char::is_whitespace)?;
                let name = name.trim_start();
                let name = name.strip_prefix('*').unwrap_or(name);
                let name = name.strip_prefix("./").unwrap_or(name);
                let ok =
                    name == file && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit());
                ok.then(|| hash.to_ascii_lowercase())
            })
        };
        Some(Pin {
            version: version.to_owned(),
            sha256_x86_64: sum("x86_64-unknown-linux-musl")?,
            sha256_aarch64: sum("aarch64-unknown-linux-musl")?,
        })
    }
}

/// What the install script is written with.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Options {
    /// `None`: no release was found for this version; the script installs the newest release
    /// and checks it against every download place that answers.
    pub pin: Option<Pin>,
    /// The team's server, asked for the lowest version it accepts. `None`: not asked.
    pub server_url: Option<String>,
}

/// The install script's bytes for `o`.
pub fn install_script(o: &Options, places: &ReleasePlaces) -> String {
    let (version, x86, arm) = match &o.pin {
        Some(p) => (
            p.version.as_str(),
            p.sha256_x86_64.as_str(),
            p.sha256_aarch64.as_str(),
        ),
        None => ("", "", ""),
    };
    INSTALL_TEMPLATE
        .replace("@VERSION@", version)
        .replace("@SHA256_X86_64@", x86)
        .replace("@SHA256_AARCH64@", arm)
        .replace("@SERVER_URL@", o.server_url.as_deref().unwrap_or(""))
        .replace("@DOWNLOAD_BASE@", &places.download_base)
        .replace("@GITHUB_REPOSITORY@", &places.github_repository)
}

/// The hook script's bytes for `o`: the server's address is filled in, so a sandbox without
/// `RONDUN_SERVER` still reaches the team server for the project files.
pub fn hook_script(o: &Options) -> String {
    HOOK_TEMPLATE.replace("@SERVER_URL@", o.server_url.as_deref().unwrap_or(""))
}

/// The words `--cloud` takes: the agent's own word, or a common other name.
pub fn cloud_named(word: &str) -> Option<Agent> {
    match word.to_ascii_lowercase().as_str() {
        "claude" | "claude-code" => Some(Agent::ClaudeCode),
        "antigravity" | "agy" => Some(Agent::Antigravity),
        "codex" | "codex-cloud" => Some(Agent::Codex),
        "cursor" | "grok" | "grok-build" => Some(Agent::Cursor),
        _ => Agent::parse(word),
    }
}

/// One hook in a cloud's hook file: the tool's event, its matcher, and how long the tool waits.
struct CloudHook {
    event: &'static str,
    matcher: Option<&'static str>,
    timeout: u32,
}

const fn h(event: &'static str, timeout: u32) -> CloudHook {
    CloudHook {
        event,
        matcher: None,
        timeout,
    }
}

/// Claude Code cloud runs a repository's hooks "the same as locally" (plan 05, 2.1). The first
/// event may install the command, so it waits longer.
const CLAUDE_CODE_HOOKS: &[CloudHook] = &[
    h("SessionStart", 30),
    h("UserPromptSubmit", 30),
    CloudHook {
        event: "PreToolUse",
        matcher: Some("Edit|Write|MultiEdit|NotebookEdit"),
        timeout: 5,
    },
    h("PostToolBatch", 5),
    h("Stop", 20),
    h("StopFailure", 20),
    h("SessionEnd", 5),
];

/// Grok Build cloud agents run these from `.cursor/hooks.json`, but no `sessionStart` or
/// `sessionEnd` (plan 05, 2.4): the first event is the start, and the idle lease the end.
const CURSOR_HOOKS: &[CloudHook] = &[
    h("beforeSubmitPrompt", 30),
    h("preToolUse", 30),
    h("postToolUse", 5),
    h("afterShellExecution", 5),
    h("stop", 20),
];

/// The command a hook file runs; `rondun`'s own arguments follow it.
fn hook_command(agent: Agent, event: &str) -> String {
    let script = match agent {
        // Claude Code runs a hook from wherever the session's directory is.
        Agent::ClaudeCode => format!("sh \"$CLAUDE_PROJECT_DIR/{HOOK_PATH}\""),
        // Grok Build runs a repository's hooks from its root.
        _ => format!("sh {HOOK_PATH}"),
    };
    format!("{script} hook {event} --agent {}", agent.as_str())
}

/// The setup step a cloud runs from a committed file.
fn install_command() -> String {
    format!("sh {INSTALL_PATH}")
}

/// `text` as a JSON string.
fn json_str(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Members of a JSON object, each already written, indented by `pad`.
fn json_object(members: &[String], pad: &str) -> String {
    if members.is_empty() {
        return "{}".into();
    }
    let inner = format!("{pad}  ");
    let body: Vec<String> = members.iter().map(|m| format!("{inner}{m}")).collect();
    format!("{{\n{}\n{pad}}}", body.join(",\n"))
}

fn json_array(items: &[String], pad: &str) -> String {
    let inner = format!("{pad}  ");
    let body: Vec<String> = items.iter().map(|m| format!("{inner}{m}")).collect();
    format!("[\n{}\n{pad}]", body.join(",\n"))
}

fn claude_settings() -> String {
    let events: Vec<String> = CLAUDE_CODE_HOOKS
        .iter()
        .map(|ch| {
            let handler = json_object(
                &[
                    format!("\"type\": {}", json_str("command")),
                    format!(
                        "\"command\": {}",
                        json_str(&hook_command(Agent::ClaudeCode, ch.event))
                    ),
                    format!("\"timeout\": {}", ch.timeout),
                ],
                "          ",
            );
            let mut group = Vec::new();
            if let Some(m) = ch.matcher {
                group.push(format!("\"matcher\": {}", json_str(m)));
            }
            group.push(format!("\"hooks\": {}", json_array(&[handler], "        ")));
            let group = json_object(&group, "      ");
            format!("{}: {}", json_str(ch.event), json_array(&[group], "    "))
        })
        .collect();
    let hooks = json_object(&events, "  ");
    format!("{}\n", json_object(&[format!("\"hooks\": {hooks}")], ""))
}

fn cursor_hooks() -> String {
    let events: Vec<String> = CURSOR_HOOKS
        .iter()
        .map(|ch| {
            let handler = json_object(
                &[
                    format!(
                        "\"command\": {}",
                        json_str(&hook_command(Agent::Cursor, ch.event))
                    ),
                    format!("\"timeout\": {}", ch.timeout),
                ],
                "      ",
            );
            format!("{}: {}", json_str(ch.event), json_array(&[handler], "    "))
        })
        .collect();
    let hooks = json_object(&events, "  ");
    format!(
        "{}\n",
        json_object(
            &["\"version\": 1".to_owned(), format!("\"hooks\": {hooks}")],
            ""
        )
    )
}

fn environment_json() -> String {
    format!(
        "{}\n",
        json_object(
            &[format!("\"install\": {}", json_str(&install_command()))],
            ""
        )
    )
}

/// The branch command the `AGENTS.md` section passes as the session: one cloud task works on one
/// branch, so its checkpoints are numbered in one place.
pub const SESSION_FROM_BRANCH: &str = "\"$(git branch --show-current)\"";

/// The command a cloud without hooks asks its agent to run at each turn's end: the same
/// `checkpoint save` the local hooks start, with the task's branch as the session.
pub fn checkpoint_command(agent: Agent) -> String {
    format!(
        "~/.rondun/bin/rondun checkpoint save --agent {} --session {SESSION_FROM_BRANCH}",
        agent.as_str()
    )
}

/// The commands a cloud without hooks asks its agent to run for the project files (plan 07,
/// 6.5): fetch at the start, send before it finishes. Through `hook.sh`, which knows the team
/// server's address, installs rondun when no install step ran, and does nothing on a laptop
/// (whose core syncs the files).
pub fn files_command(direction: &str) -> String {
    format!("sh .rondun/cloud/hook.sh files {direction}")
}

/// The versions of the `AGENTS.md` section, oldest first. A repository connected by an older
/// version holds that version's block: connect replaces it with the newest, and disconnect
/// removes any of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Section {
    /// Checkpoints only.
    Checkpoints,
    /// Checkpoints, and the project files.
    WithFiles,
    /// Checkpoints, the project files, and that documents for a person are saved there too.
    WithDocuments,
}

impl Section {
    const NEWEST: Section = Section::WithDocuments;
    const ALL: [Section; 3] = [
        Section::Checkpoints,
        Section::WithFiles,
        Section::WithDocuments,
    ];
}

/// The section a cloud without hooks gets in `AGENTS.md`, without its marker lines and with
/// `\n` line endings.
fn agents_md_section(agent: Agent, version: Section) -> String {
    let (title, extra) = match agent {
        Agent::Codex => (
            "Codex Cloud",
            "If the task has SSH access, the person can also run the same command over SSH.\n",
        ),
        _ => ("Antigravity Remote Agents", ""),
    };
    let files = match version {
        Section::Checkpoints => String::new(),
        Section::WithFiles => format!(
            "At the start of your work run: `{pull}`\n\
             Before you finish run:         `{push}`\n\
             Project files (plans, documents, scripts; not in git) are then in .rondun/files/.\n\
             Save your plan there as personal/plans/<name>.md. Never `git add` anything under .rondun/.\n\
             \n",
            pull = files_command("pull"),
            push = files_command("push"),
        ),
        Section::WithDocuments => format!(
            "At the start of your work run: `{pull}`\n\
             Before you finish run:         `{push}`\n\
             Project files (plans, documents, scripts; not in git) are then in .rondun/files/.\n\
             Save your plan there as personal/plans/<name>.md. Never `git add` anything under .rondun/.\n\
             Save any proposal, notes or other document for a person there too, before you say\n\
             you are done, not as a file in the repository.\n\
             \n",
            pull = files_command("pull"),
            push = files_command("push"),
        ),
    };
    format!(
        "## rondun in {title}\n\
         \n\
         This repository reports its work to rondun, so the team sees who works on what.\n\
         {title} runs no hooks, so please do this yourself:\n\
         \n\
         - Before you end each turn, commit your work to the task's branch and push it.\n\
         - Then run `{command}`. It saves the\n  \
           uncommitted work and the facts of the session. If the command isn't there, skip it.\n\
         - Write every message the person sent you into the commit message, word for word.\n\
         \n\
         {files}{extra}",
        command = checkpoint_command(agent),
    )
}

fn marker_begin(agent: Agent) -> String {
    format!("<!-- rondun cloud: {} -->", agent.as_str())
}

fn marker_end(agent: Agent) -> String {
    format!("<!-- /rondun cloud: {} -->", agent.as_str())
}

/// The `AGENTS.md` block with `nl` line endings, markers included, ending with a line break.
fn agents_md_block(agent: Agent, nl: &str) -> String {
    agents_md_block_of(agent, nl, Section::NEWEST)
}

/// The block of one version of the section.
fn agents_md_block_of(agent: Agent, nl: &str, version: Section) -> String {
    let body = agents_md_section(agent, version);
    let body = body.trim_end_matches('\n');
    format!("{}\n{body}\n{}\n", marker_begin(agent), marker_end(agent)).replace('\n', nl)
}

/// What one file gets.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Content {
    /// A JSON file of ours, whole, when it doesn't exist yet.
    Json(String),
    /// A script of ours, whole. Rewritten while it is ours (it starts with our mark).
    Script(String),
    /// A block in `AGENTS.md`.
    AgentsMd(Agent),
}

/// One repository file a cloud needs.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Need {
    path: &'static str,
    content: Content,
}

/// The files only this cloud uses.
fn own_files(agent: Agent) -> Vec<Need> {
    let json = |path, text| Need {
        path,
        content: Content::Json(text),
    };
    let block = |agent| Need {
        path: "AGENTS.md",
        content: Content::AgentsMd(agent),
    };
    match agent {
        Agent::ClaudeCode => vec![json(".claude/settings.json", claude_settings())],
        Agent::Cursor => vec![
            json(".cursor/hooks.json", cursor_hooks()),
            json(".cursor/environment.json", environment_json()),
        ],
        Agent::Codex => vec![block(Agent::Codex)],
        Agent::Antigravity => vec![
            json(".agents/environment.json", environment_json()),
            block(Agent::Antigravity),
        ],
    }
}

/// Whether this cloud runs our hook script.
fn uses_hook_script(agent: Agent) -> bool {
    matches!(agent, Agent::ClaudeCode | Agent::Cursor)
}

fn shared_files(agent: Agent, o: &Options, places: &ReleasePlaces) -> Vec<Need> {
    let mut out = vec![Need {
        path: INSTALL_PATH,
        content: Content::Script(install_script(o, places)),
    }];
    if uses_hook_script(agent) {
        out.push(Need {
            path: HOOK_PATH,
            content: Content::Script(hook_script(o)),
        });
    }
    out
}

/// One change to one file, or why it can't be made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// Write the file whole: it doesn't exist, or it is a script of ours.
    Write { path: String, text: String },
    /// Delete the file: it holds only what we wrote.
    Delete { path: String },
    /// Already as it should be.
    Keep { path: String },
    /// Can't be done safely; the person does it. `piece` is what to add or remove.
    ByHand {
        path: String,
        why: String,
        piece: String,
    },
}

impl Step {
    pub fn path(&self) -> &str {
        match self {
            Step::Write { path, .. }
            | Step::Delete { path }
            | Step::Keep { path }
            | Step::ByHand { path, .. } => path,
        }
    }

    /// Whether this step changes the file.
    pub fn changes(&self) -> bool {
        matches!(self, Step::Write { .. } | Step::Delete { .. })
    }
}

/// The line ending a text uses: `\r\n` if it has any, else `\n`.
fn line_ending(text: &str) -> &'static str {
    if text.contains("\r\n") { "\r\n" } else { "\n" }
}

/// `text` with our `AGENTS.md` block for `agent` added, or an older version's block replaced
/// by the newest. `None` if the newest is already there, or a block of ours was edited (the
/// person's edit stays).
fn with_block(text: &str, agent: Agent) -> Option<String> {
    let nl = line_ending(text);
    let block = agents_md_block(agent, nl);
    if text.contains(&marker_begin(agent)) {
        if text.contains(&block) {
            return None;
        }
        return Section::ALL.iter().find_map(|&v| {
            let old = agents_md_block_of(agent, nl, v);
            (text.matches(&old).count() == 1).then(|| text.replacen(&old, &block, 1))
        });
    }
    Some(if text.is_empty() {
        block
    } else if text.ends_with('\n') {
        format!("{text}{nl}{block}")
    } else {
        format!("{block}{nl}{text}")
    })
}

/// `text` without our block for `agent` (of any version), exactly as it was before; `None` if
/// no version's block is there once, unchanged.
fn without_block(text: &str, agent: Agent) -> Option<String> {
    let nl = line_ending(text);
    Section::ALL
        .iter()
        .rev()
        .find_map(|&v| without_block_of(text, &agents_md_block_of(agent, nl, v), nl))
}

fn without_block_of(text: &str, block: &str, nl: &str) -> Option<String> {
    // A file we created. (An empty file that was there before can't be told apart from none,
    // so it goes too.)
    if text == block {
        return Some(String::new());
    }
    let first = format!("{block}{nl}");
    if let Some(rest) = text.strip_prefix(&first)
        && !rest.contains(block)
    {
        return Some(rest.to_owned());
    }
    let appended = format!("{nl}{block}");
    if text.matches(&appended).count() == 1 {
        return Some(text.replacen(&appended, "", 1));
    }
    None
}

fn connect_step(need: &Need, current: Option<&str>) -> Step {
    let path = need.path.to_owned();
    match (&need.content, current) {
        (Content::Json(text) | Content::Script(text), None) => Step::Write {
            path,
            text: text.clone(),
        },
        (Content::Json(text) | Content::Script(text), Some(now)) if now == text => {
            Step::Keep { path }
        }
        (Content::Script(text), Some(now)) if now.starts_with(SCRIPT_MARK) => Step::Write {
            path,
            text: text.clone(),
        },
        (Content::Script(text), Some(_)) => Step::ByHand {
            path,
            why: "a file of someone else's is there".into(),
            piece: text.clone(),
        },
        (Content::Json(text), Some(_)) => Step::ByHand {
            path,
            why: "the file exists; add these entries to it by hand".into(),
            piece: text.clone(),
        },
        (Content::AgentsMd(agent), now) => match with_block(now.unwrap_or(""), *agent) {
            Some(text) => Step::Write { path, text },
            None => Step::Keep { path },
        },
    }
}

fn disconnect_step(need: &Need, current: Option<&str>) -> Step {
    let path = need.path.to_owned();
    match (&need.content, current) {
        (_, None) => Step::Keep { path },
        (Content::Json(text), Some(now)) if now == text => Step::Delete { path },
        (Content::Script(_), Some(now)) if now.starts_with(SCRIPT_MARK) => Step::Delete { path },
        (Content::Json(text) | Content::Script(text), Some(now)) => {
            // A JSON file of the person's with our entries added by hand, or one edited since.
            if now.contains(HOOK_PATH) || now.contains(INSTALL_PATH) {
                Step::ByHand {
                    path,
                    why: "the file holds more than ours; remove our entries by hand".into(),
                    piece: text.clone(),
                }
            } else {
                Step::Keep { path }
            }
        }
        (Content::AgentsMd(agent), Some(now)) => {
            if !now.contains(&marker_begin(*agent)) {
                return Step::Keep { path };
            }
            match without_block(now, *agent) {
                Some(rest) if rest.is_empty() => Step::Delete { path },
                Some(rest) => Step::Write { path, text: rest },
                None => Step::ByHand {
                    path,
                    why: "our section was edited; remove it by hand".into(),
                    piece: agents_md_block(*agent, line_ending(now)),
                },
            }
        }
    }
}

/// Whether `agent`'s own files hold our pieces now. Read from the files; never stored.
pub fn connected(agent: Agent, read: &dyn Fn(&str) -> Option<String>) -> bool {
    own_files(agent).iter().all(|need| {
        let Some(now) = read(need.path) else {
            return false;
        };
        match &need.content {
            Content::AgentsMd(a) => now.contains(&marker_begin(*a)),
            Content::Json(_) | Content::Script(_) => {
                now.contains(HOOK_PATH) || now.contains(INSTALL_PATH)
            }
        }
    })
}

/// The steps that connect `agent`'s cloud in a repository whose files `read` returns.
/// Connecting twice gives only `Keep` steps the second time.
pub fn connect(
    agent: Agent,
    o: &Options,
    places: &ReleasePlaces,
    read: &dyn Fn(&str) -> Option<String>,
) -> Vec<Step> {
    let mut steps = Vec::new();
    let mut text_of: std::collections::BTreeMap<&str, Option<String>> = Default::default();
    for need in shared_files(agent, o, places)
        .iter()
        .chain(&own_files(agent))
    {
        // Two needs of one file (AGENTS.md) see each other's change.
        let now = text_of
            .entry(need.path)
            .or_insert_with(|| read(need.path))
            .clone();
        let step = connect_step(need, now.as_deref());
        if let Step::Write { text, .. } = &step {
            text_of.insert(need.path, Some(text.clone()));
        }
        steps.push(step);
    }
    steps
}

/// The steps that disconnect `agent`'s cloud. A shared script stays while another cloud that
/// uses it is still connected.
pub fn disconnect(agent: Agent, read: &dyn Fn(&str) -> Option<String>) -> Vec<Step> {
    let others: Vec<Agent> = Agent::ALL
        .iter()
        .copied()
        .filter(|&a| a != agent && connected(a, read))
        .collect();
    let mut steps = Vec::new();
    for need in shared_files(agent, &Options::default(), &ReleasePlaces::get()) {
        let still_used = others
            .iter()
            .any(|&a| need.path == INSTALL_PATH || uses_hook_script(a));
        let step = if still_used {
            Step::Keep {
                path: need.path.into(),
            }
        } else {
            disconnect_step(&need, read(need.path).as_deref())
        };
        steps.push(step);
    }
    let mut text_of: std::collections::BTreeMap<&str, Option<String>> = Default::default();
    for need in own_files(agent) {
        let now = text_of
            .entry(need.path)
            .or_insert_with(|| read(need.path))
            .clone();
        let step = disconnect_step(&need, now.as_deref());
        match &step {
            Step::Write { text, .. } => {
                text_of.insert(need.path, Some(text.clone()));
            }
            Step::Delete { .. } => {
                text_of.insert(need.path, None);
            }
            _ => {}
        }
        steps.push(step);
    }
    steps
}

/// What the person does in the cloud's own settings, which no file can do: the secret, the
/// allowed host, the setup step.
pub fn setup_guide(agent: Agent, places: &ReleasePlaces) -> String {
    let host = if places.base_is_placeholder() {
        "the product's download host (none yet), github.com and release-assets.githubusercontent.com".to_owned()
    } else {
        format!(
            "{} and github.com",
            places.download_base.trim_start_matches("https://")
        )
    };
    let key = "a cloud key (`asc_…`) made in rondun for this repository and this cloud";
    let install = install_command();
    match agent {
        Agent::ClaudeCode => format!(
            "In claude.ai, the cloud environment of this repository:\n\
             1. Add a network secret, type Bearer, for the team server's host, holding {key}.\n\
             2. Setup script: `{install}` (else the first hook installs it).\n\
             3. Allow {host}.\n\
             Hooks run only in sessions with this one repository.\n"
        ),
        Agent::Cursor => format!(
            "In Grok Build's cloud agent settings:\n\
             1. Add an HTTP secret, scheme Bearer, for the team server's exact host, holding {key}.\n\
             2. With a network allowlist, allow the team server's host and {host}.\n\
             `.cursor/environment.json` installs the command; the hooks need no other step.\n"
        ),
        Agent::Codex => format!(
            "In the Codex Cloud environment of this repository:\n\
             1. Add an environment-owned network secret for the team server's host, holding {key}.\n\
             2. Setup script: `{install}`. Turn on the package managers preset, or allow {host}.\n\
             Codex Cloud runs no hooks: AGENTS.md asks the agent to push and save a checkpoint.\n"
        ),
        Agent::Antigravity => format!(
            "In Antigravity, Settings or Project Settings > Environment:\n\
             1. Add a network secret for the team server's host, holding {key}.\n\
             2. Allow {host} if the environment limits the network.\n\
             `.agents/environment.json` installs the command; AGENTS.md asks the agent to save a\n\
             checkpoint, since Remote Agents run no hooks.\n"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    /// A repository as a map of path to text, with the steps applied the way the command does.
    #[derive(Default)]
    struct Repo(RefCell<BTreeMap<String, String>>);

    impl Repo {
        fn with(files: &[(&str, &str)]) -> Repo {
            let r = Repo::default();
            for (p, t) in files {
                r.0.borrow_mut().insert((*p).into(), (*t).into());
            }
            r
        }
        fn read(&self) -> impl Fn(&str) -> Option<String> + '_ {
            move |p| self.0.borrow().get(p).cloned()
        }
        fn apply(&self, steps: &[Step]) {
            for s in steps {
                match s {
                    Step::Write { path, text } => {
                        self.0.borrow_mut().insert(path.clone(), text.clone());
                    }
                    Step::Delete { path } => {
                        self.0.borrow_mut().remove(path);
                    }
                    _ => {}
                }
            }
        }
        fn snapshot(&self) -> BTreeMap<String, String> {
            self.0.borrow().clone()
        }
    }

    fn places() -> ReleasePlaces {
        ReleasePlaces {
            download_base: "https://example.invalid".into(),
            github_repository: "owner/rondun".into(),
        }
    }

    fn opts() -> Options {
        Options {
            pin: Some(Pin {
                version: "1.2.3".into(),
                sha256_x86_64: "a".repeat(64),
                sha256_aarch64: "b".repeat(64),
            }),
            server_url: Some("https://api.example.invalid".into()),
        }
    }

    fn connect_all(repo: &Repo, agent: Agent) {
        let steps = connect(agent, &opts(), &places(), &repo.read());
        assert!(
            steps.iter().all(|s| !matches!(s, Step::ByHand { .. })),
            "{steps:?}"
        );
        repo.apply(&steps);
    }

    #[test]
    fn each_cloud_writes_its_files_and_connecting_again_changes_nothing() {
        for &agent in Agent::ALL {
            let repo = Repo::default();
            connect_all(&repo, agent);
            assert!(connected(agent, &repo.read()), "{agent:?}");
            let first = repo.snapshot();
            assert!(first.contains_key(INSTALL_PATH));
            assert_eq!(first.contains_key(HOOK_PATH), uses_hook_script(agent));
            let again = connect(agent, &opts(), &places(), &repo.read());
            assert!(again.iter().all(|s| !s.changes()), "{agent:?}: {again:?}");
        }
    }

    #[test]
    fn the_same_inputs_give_the_same_bytes() {
        for &agent in Agent::ALL {
            let a = Repo::default();
            let b = Repo::default();
            connect_all(&a, agent);
            connect_all(&b, agent);
            assert_eq!(a.snapshot(), b.snapshot());
        }
    }

    #[test]
    fn disconnect_leaves_the_repository_as_it_was_byte_for_byte() {
        let agents_md = "# Agents\r\n\r\nRun the tests.\r\n";
        for &agent in Agent::ALL {
            let repo = Repo::with(&[("AGENTS.md", agents_md), ("README.md", "hi")]);
            let before = repo.snapshot();
            connect_all(&repo, agent);
            assert_ne!(repo.snapshot(), before);
            repo.apply(&disconnect(agent, &repo.read()));
            assert_eq!(repo.snapshot(), before, "{agent:?}");
            assert!(!connected(agent, &repo.read()));
        }
    }

    #[test]
    fn a_file_without_a_last_line_break_gets_the_section_first_and_loses_it_exactly() {
        let repo = Repo::with(&[("AGENTS.md", "no break at the end")]);
        connect_all(&repo, Agent::Codex);
        let text = repo.read()("AGENTS.md").unwrap();
        assert!(text.starts_with(&marker_begin(Agent::Codex)), "{text}");
        assert!(text.ends_with("\nno break at the end"));
        repo.apply(&disconnect(Agent::Codex, &repo.read()));
        assert_eq!(repo.read()("AGENTS.md").unwrap(), "no break at the end");
    }

    #[test]
    fn a_shared_script_stays_while_another_cloud_uses_it() {
        let repo = Repo::default();
        connect_all(&repo, Agent::ClaudeCode);
        connect_all(&repo, Agent::Codex);
        repo.apply(&disconnect(Agent::ClaudeCode, &repo.read()));
        let files = repo.snapshot();
        assert!(
            files.contains_key(INSTALL_PATH),
            "Codex still installs with it"
        );
        assert!(
            !files.contains_key(HOOK_PATH),
            "no cloud with hooks is left"
        );
        assert!(!files.contains_key(".claude/settings.json"));
        repo.apply(&disconnect(Agent::Codex, &repo.read()));
        assert!(repo.snapshot().is_empty(), "{:?}", repo.snapshot());
    }

    #[test]
    fn codex_and_antigravity_each_keep_their_own_section() {
        let repo = Repo::with(&[("AGENTS.md", "# Agents\n")]);
        connect_all(&repo, Agent::Codex);
        connect_all(&repo, Agent::Antigravity);
        repo.apply(&disconnect(Agent::Codex, &repo.read()));
        let text = repo.read()("AGENTS.md").unwrap();
        assert!(!text.contains(&marker_begin(Agent::Codex)));
        assert!(text.contains(&marker_begin(Agent::Antigravity)));
        repo.apply(&disconnect(Agent::Antigravity, &repo.read()));
        assert_eq!(repo.read()("AGENTS.md").unwrap(), "# Agents\n");
    }

    #[test]
    fn an_existing_json_file_is_left_to_the_person() {
        let mine = "{\n  \"permissions\": {}\n}\n";
        let repo = Repo::with(&[(".claude/settings.json", mine)]);
        let steps = connect(Agent::ClaudeCode, &opts(), &places(), &repo.read());
        let by_hand: Vec<_> = steps
            .iter()
            .filter(|s| matches!(s, Step::ByHand { .. }))
            .collect();
        assert_eq!(by_hand.len(), 1);
        assert_eq!(by_hand[0].path(), ".claude/settings.json");
        repo.apply(&steps);
        assert_eq!(repo.read()(".claude/settings.json").unwrap(), mine);
        // Not connected, and disconnect leaves the person's file alone.
        assert!(!connected(Agent::ClaudeCode, &repo.read()));
        let undo = disconnect(Agent::ClaudeCode, &repo.read());
        repo.apply(&undo);
        assert_eq!(repo.read()(".claude/settings.json").unwrap(), mine);
    }

    #[test]
    fn an_edited_section_is_not_removed() {
        let repo = Repo::with(&[("AGENTS.md", "# A\n")]);
        connect_all(&repo, Agent::Codex);
        let edited = repo.read()("AGENTS.md")
            .unwrap()
            .replace("Before you end", "When you end");
        repo.0
            .borrow_mut()
            .insert("AGENTS.md".into(), edited.clone());
        let steps = disconnect(Agent::Codex, &repo.read());
        assert!(
            steps
                .iter()
                .any(|s| matches!(s, Step::ByHand { path, .. } if path == "AGENTS.md"))
        );
        repo.apply(&steps);
        assert_eq!(repo.read()("AGENTS.md").unwrap(), edited);
    }

    #[test]
    fn a_section_an_older_version_wrote_is_brought_up_to_date_and_removed_exactly() {
        for version in [Section::Checkpoints, Section::WithFiles] {
            for agent in [Agent::Codex, Agent::Antigravity] {
                for nl in ["\n", "\r\n"] {
                    let before = format!("# Agents{nl}{nl}Run the tests.{nl}");
                    let old = format!("{before}{nl}{}", agents_md_block_of(agent, nl, version));
                    let repo = Repo::with(&[("AGENTS.md", &old)]);
                    connect_all(&repo, agent);
                    let text = repo.read()("AGENTS.md").unwrap();
                    assert!(text.contains(&files_command("pull")), "{agent:?}: {text}");
                    assert_eq!(text.matches(&marker_begin(agent)).count(), 1, "{text}");
                    assert_eq!(text, format!("{before}{nl}{}", agents_md_block(agent, nl)));
                    // And an old block is removed by disconnect too, byte for byte.
                    let repo = Repo::with(&[("AGENTS.md", &old)]);
                    repo.apply(&disconnect(agent, &repo.read()));
                    assert_eq!(repo.read()("AGENTS.md").unwrap(), before, "{agent:?}");
                }
            }
        }
    }

    #[test]
    fn a_cloud_without_hooks_is_told_to_pull_and_push_the_project_files() {
        for agent in [Agent::Codex, Agent::Antigravity] {
            let text = agents_md_section(agent, Section::NEWEST);
            assert!(
                text.contains("sh .rondun/cloud/hook.sh files pull"),
                "{text}"
            );
            assert!(
                text.contains("sh .rondun/cloud/hook.sh files push"),
                "{text}"
            );
            assert!(text.contains("personal/plans/<name>.md"), "{text}");
            assert!(
                text.contains("Save any proposal, notes or other document for a person there too"),
                "{text}"
            );
            assert!(
                text.contains("Never `git add` anything under .rondun/."),
                "{text}"
            );
        }
    }

    #[test]
    fn a_script_of_ours_is_rewritten_with_a_new_pin() {
        let repo = Repo::default();
        connect_all(&repo, Agent::Codex);
        let mut newer = opts();
        newer.pin.as_mut().unwrap().version = "1.3.0".into();
        let steps = connect(Agent::Codex, &newer, &places(), &repo.read());
        repo.apply(&steps);
        let script = repo.read()(INSTALL_PATH).unwrap();
        assert!(script.contains("PIN_VERSION='1.3.0'"));
    }

    #[test]
    fn the_install_script_has_no_placeholder_left() {
        for o in [opts(), Options::default()] {
            let s = install_script(&o, &places());
            for p in [
                "@VERSION@",
                "@SHA256_",
                "@SERVER_URL@",
                "@DOWNLOAD_BASE@",
                "@GITHUB_REPOSITORY@",
            ] {
                assert!(!s.contains(p), "{p}");
            }
            assert!(s.starts_with(SCRIPT_MARK));
        }
        for o in [opts(), Options::default()] {
            let s = hook_script(&o);
            assert!(!s.contains("@SERVER_URL@"));
            assert!(s.starts_with(SCRIPT_MARK));
        }
    }

    /// Runs the hook script as a sandbox would, with a fake `rondun` that prints the
    /// server's address it was given. `None` where no `sh` runs.
    fn run_hook_sh(script: &str, server_env: Option<&str>) -> Option<String> {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("as-hook-sh-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let home = dir.join("home");
        std::fs::create_dir_all(home.join("cloud")).unwrap();
        std::fs::create_dir_all(home.join("bin")).unwrap();
        std::fs::write(home.join("cloud/installed"), "").unwrap();
        let bin = home.join("bin/rondun");
        std::fs::write(
            &bin,
            "#!/bin/sh\nprintf '%s|%s' \"${RONDUN_SERVER:-}\" \"$*\"\n",
        )
        .unwrap();
        let hook = dir.join("hook.sh");
        std::fs::write(&hook, script).unwrap();
        // `chmod` through the shell itself, so the test has no code of its own per system.
        let mut cmd = std::process::Command::new("sh");
        cmd.arg("-c")
            .arg("chmod +x \"$1\" && exec sh \"$2\" hook Stop --agent claude-code")
            .arg("sh")
            .arg(&bin)
            .arg(&hook)
            .env("RONDUN_HOME", &home)
            .env_remove("RONDUN_SERVER")
            .stdin(std::process::Stdio::null());
        if let Some(v) = server_env {
            cmd.env("RONDUN_SERVER", v);
        }
        let out = cmd.output().ok();
        let _ = std::fs::remove_dir_all(&dir);
        let out = out?;
        assert!(out.status.success(), "{out:?}");
        Some(String::from_utf8(out.stdout).unwrap())
    }

    /// Runs the hook script where it has nothing to run: on a laptop (`installed` false: no
    /// install step ran and no cloud variable is set), or in a sandbox whose install left no
    /// program. `None` where no `sh` runs.
    fn run_hook_sh_with_no_program(installed: bool, args: &[&str]) -> Option<String> {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("as-hook-quiet-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let home = dir.join("home");
        std::fs::create_dir_all(home.join("cloud")).unwrap();
        let hook = dir.join("hook.sh");
        std::fs::write(&hook, hook_script(&opts())).unwrap();
        // An install step that leaves no program.
        std::fs::write(dir.join("install.sh"), "exit 0\n").unwrap();
        if installed {
            std::fs::write(home.join("cloud/installed"), "").unwrap();
        }
        let out = std::process::Command::new("sh")
            .arg(&hook)
            .args(args)
            .env("RONDUN_HOME", &home)
            .env_remove("CLAUDE_CODE_REMOTE")
            .env_remove("RONDUN_CLOUD")
            .stdin(std::process::Stdio::null())
            .output()
            .ok();
        let _ = std::fs::remove_dir_all(&dir);
        let out = out?;
        assert!(out.status.success(), "{out:?}");
        Some(String::from_utf8(out.stdout).unwrap())
    }

    /// Grok Build's desktop app blocks a `preToolUse` whose output isn't JSON. The script ended
    /// with no output on a laptop and after a failed install, so every tool call was blocked
    /// there. It answers as `rondun hook` does when it has nothing to say
    /// (`adapters::answer::quiet`), and prints nothing for the other tools.
    #[test]
    fn hook_sh_with_nothing_to_run_still_answers_grok_build() {
        if run_hook_sh_with_no_program(false, &["hook", "stop", "--agent", "cursor"]).is_none() {
            return; // No `sh` on this machine.
        }
        for installed in [false, true] {
            for (args, want) in [
                (
                    ["hook", "preToolUse", "--agent", "cursor"],
                    r#"{"permission":"allow"}"#,
                ),
                (
                    ["hook", "beforeSubmitPrompt", "--agent", "cursor"],
                    r#"{"continue":true}"#,
                ),
                (["hook", "postToolUse", "--agent", "cursor"], "{}"),
                (["hook", "afterShellExecution", "--agent", "cursor"], "{}"),
                (["hook", "stop", "--agent", "cursor"], "{}"),
                (["hook", "PreToolUse", "--agent", "claude-code"], ""),
                (["hook", "Stop", "--agent", "claude-code"], ""),
            ] {
                assert_eq!(
                    run_hook_sh_with_no_program(installed, &args).unwrap(),
                    want,
                    "{args:?} installed: {installed}"
                );
            }
            assert_eq!(
                run_hook_sh_with_no_program(installed, &["files", "pull"]).unwrap(),
                ""
            );
        }
        // Every event the committed hooks file runs has an answer.
        for ch in CURSOR_HOOKS {
            let args = ["hook", ch.event, "--agent", "cursor"];
            assert!(
                run_hook_sh_with_no_program(false, &args)
                    .unwrap()
                    .starts_with('{'),
                "{}",
                ch.event
            );
        }
    }

    #[test]
    fn hook_sh_exports_the_servers_address() {
        let filled = hook_script(&opts());
        if run_hook_sh(&filled, None).is_none() {
            return; // No `sh` on this machine.
        }
        assert_eq!(
            run_hook_sh(&filled, None).unwrap(),
            "https://api.example.invalid|hook Stop --agent claude-code"
        );
        // The sandbox's own variable wins over the committed address.
        assert_eq!(
            run_hook_sh(&filled, Some("https://other.invalid")).unwrap(),
            "https://other.invalid|hook Stop --agent claude-code"
        );
        // No address anywhere: none is made up.
        assert_eq!(
            run_hook_sh(&hook_script(&Options::default()), None).unwrap(),
            "|hook Stop --agent claude-code"
        );
        // The template itself, as it is committed in this repository, names no server.
        assert_eq!(
            run_hook_sh(HOOK_TEMPLATE, None).unwrap(),
            "|hook Stop --agent claude-code"
        );
    }

    #[test]
    fn a_pin_needs_both_linux_builds() {
        let x = "1".repeat(64);
        let a = "2".repeat(64);
        let sums = format!(
            "{x}  rondun-x86_64-unknown-linux-musl.tar.gz\n{a} *./rondun-aarch64-unknown-linux-musl.tar.gz\n"
        );
        let pin = Pin::from_sums("0.4.0", &sums).unwrap();
        assert_eq!((pin.sha256_x86_64, pin.sha256_aarch64), (x.clone(), a));
        assert_eq!(Pin::from_sums("0.4", &sums), None);
        let one = format!("{x}  rondun-x86_64-unknown-linux-musl.tar.gz\n");
        assert_eq!(Pin::from_sums("0.4.0", &one), None);
    }

    #[test]
    fn hook_lines_call_the_script_with_ronduns_own_arguments() {
        let s = claude_settings();
        assert!(s.contains(r#""sh \"$CLAUDE_PROJECT_DIR/.rondun/cloud/hook.sh\" hook Stop --agent claude-code""#), "{s}");
        let c = cursor_hooks();
        assert!(
            c.contains("\"sh .rondun/cloud/hook.sh hook stop --agent cursor\""),
            "{c}"
        );
        assert!(
            !c.contains("sessionStart"),
            "Grok Build cloud runs no sessionStart"
        );
    }

    #[test]
    fn cloud_words() {
        assert_eq!(cloud_named("grok"), Some(Agent::Cursor));
        assert_eq!(cloud_named("claude-code"), Some(Agent::ClaudeCode));
        assert_eq!(cloud_named("nope"), None);
    }
}
