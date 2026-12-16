//! `rondun connect`, `disconnect`, `doctor` and `uninstall`, run as the real command on a
//! temporary home. Never the real `~/.claude`, `~/.codex`, `~/.gemini`, `~/.grok` or `~/.cursor`.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

struct Home(PathBuf);

impl Home {
    fn new(name: &str) -> Home {
        let p = std::env::temp_dir().join(format!("as-connect-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(p.join("home")).unwrap();
        Home(p)
    }

    fn home(&self) -> PathBuf {
        self.0.join("home")
    }

    fn run(&self, args: &[&str]) -> Output {
        // Outside any git repository, so connect never offers a hook in this checkout.
        self.run_in(&self.0, args)
    }

    fn run_in(&self, dir: &Path, args: &[&str]) -> Output {
        let mut c = Command::new(env!("CARGO_BIN_EXE_rondun"));
        c.current_dir(dir);
        c.args(args)
            .env("HOME", self.home())
            .env("USERPROFILE", self.home())
            .env("RONDUN_HOME", self.0.join("as"))
            .env("LOCALAPPDATA", self.0.join("local"))
            .stdin(Stdio::null());
        for v in [
            "CODEX_HOME",
            "CLAUDE_CONFIG_DIR",
            "XDG_DATA_HOME",
            "XDG_RUNTIME_DIR",
        ] {
            c.env_remove(v);
        }
        c.output().unwrap()
    }

    fn put(&self, rel: &str, bytes: &[u8]) -> PathBuf {
        let p = self.home().join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, bytes).unwrap();
        p
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn sample(tool: &str, name: &str) -> Vec<u8> {
    testkit::settings_samples(tool)
        .into_iter()
        .find(|(n, _)| n == name)
        .unwrap()
        .1
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn read(p: &Path) -> Option<Vec<u8>> {
    std::fs::read(p).ok()
}

#[test]
fn connect_previews_asks_writes_and_disconnect_gives_the_bytes_back() {
    let h = Home::new("one");
    let original = sample("claude-code", "other-hooks.crlf.json");
    let file = h.put(".claude/settings.json", &original);

    let o = h.run(&["connect", "claude-code", "--preview"]);
    assert_eq!(o.status.code(), Some(0), "{}", text(&o));
    let shown = text(&o);
    assert!(shown.contains("SessionStart (Session start)"), "{shown}");
    assert!(shown.contains(" + "), "{shown}");
    assert_eq!(read(&file), Some(original.clone()));

    // No terminal and no --yes: nothing is written.
    let o = h.run(&["connect", "claude-code"]);
    assert_eq!(o.status.code(), Some(2), "{}", text(&o));
    assert_eq!(read(&file), Some(original.clone()));

    let o = h.run(&["connect", "claude-code", "--yes"]);
    assert_eq!(o.status.code(), Some(0), "{}", text(&o));
    let written = String::from_utf8(read(&file).unwrap()).unwrap();
    assert!(written.contains("\"--agent\""), "{written}");
    assert!(!written.replace("\r\n", "").contains('\n'), "CRLF kept");

    let o = h.run(&["connect", "claude-code", "--yes"]);
    assert!(text(&o).contains("already connected"), "{}", text(&o));

    let o = h.run(&["doctor"]);
    let shown = text(&o);
    assert!(shown.contains("Waiting for the first event"), "{shown}");
    // The command isn't installed in this home, and a tool is connected: a problem.
    assert_eq!(o.status.code(), Some(1), "{shown}");

    let o = h.run(&["disconnect", "claude-code"]);
    assert_eq!(o.status.code(), Some(0), "{}", text(&o));
    assert_eq!(read(&file), Some(original));
    let o = h.run(&["disconnect"]);
    assert!(text(&o).contains("No tool is connected"), "{}", text(&o));
}

#[test]
fn connect_without_a_tool_takes_the_installed_ones_and_uninstall_undoes_all() {
    let h = Home::new("all");
    let claude = h.put(
        ".claude/settings.json",
        &sample("claude-code", "typical.json"),
    );
    let codex = h.put(".codex/hooks.json", &sample("codex", "comments.jsonc.json"));
    let cursor = h.home().join(".cursor/hooks.json");
    let gemini = h.home().join(".gemini/config/hooks.json");

    let o = h.run(&["connect", "--yes"]);
    assert_eq!(o.status.code(), Some(0), "{}", text(&o));
    assert!(text(&o).contains("/hooks"), "Codex's approval is named");
    assert_ne!(read(&claude), Some(sample("claude-code", "typical.json")));
    assert_ne!(read(&codex), Some(sample("codex", "comments.jsonc.json")));
    assert!(read(&cursor).is_none() && read(&gemini).is_none());

    // A command to remove.
    let command = h.0.join("as/bin").join(if cfg_windows() {
        "rondun.exe"
    } else {
        "rondun"
    });
    std::fs::create_dir_all(command.parent().unwrap()).unwrap();
    std::fs::write(&command, b"").unwrap();

    let o = h.run(&["uninstall", "--yes"]);
    assert_eq!(o.status.code(), Some(0), "{}", text(&o));
    assert_eq!(read(&claude), Some(sample("claude-code", "typical.json")));
    assert_eq!(read(&codex), Some(sample("codex", "comments.jsonc.json")));
    assert!(!command.exists());
    assert!(text(&o).contains("data is kept"), "{}", text(&o));
}

#[test]
fn a_file_the_writer_cant_read_is_left_alone() {
    let h = Home::new("bad");
    let file = h.put(".gemini/config/hooks.json", b"{ not json");
    let o = h.run(&["connect", "antigravity", "--yes"]);
    assert_eq!(o.status.code(), Some(1), "{}", text(&o));
    assert_eq!(read(&file), Some(b"{ not json".to_vec()));
    let o = h.run(&["connect", "nothing-like-this"]);
    assert_eq!(o.status.code(), Some(2));
}

/// Each tool's folder, and the files `connect` writes in it, as paths under the home.
const FRESH: [(&str, &[&str], &[&str]); 4] = [
    ("claude-code", &[".claude"], &[".claude/settings.json"]),
    ("codex", &[".codex"], &[".codex/hooks.json"]),
    (
        "cursor",
        &[".cursor", ".grok"],
        &[".cursor/hooks.json", ".grok/hooks/rondun.json"],
    ),
    ("antigravity", &[".gemini"], &[".gemini/config/hooks.json"]),
];

/// A fresh machine: the tool is installed, but its settings file doesn't exist yet. Connect
/// creates it; disconnect and uninstall delete it again, and doctor shows the tool meanwhile.
#[test]
fn on_a_machine_without_the_settings_file_connect_creates_it_and_disconnect_deletes_it() {
    for (tool, folders, files) in FRESH {
        let h = Home::new(&format!("fresh-{tool}"));
        for f in folders {
            std::fs::create_dir_all(h.home().join(f)).unwrap();
        }
        let o = h.run(&["connect", tool, "--yes"]);
        assert_eq!(o.status.code(), Some(0), "{tool}: {}", text(&o));
        for f in files {
            let written = read(&h.home().join(f)).unwrap_or_else(|| panic!("{tool}: {f}"));
            assert!(
                String::from_utf8(written).unwrap().contains("--agent"),
                "{tool}: {f}"
            );
        }
        let o = h.run(&["doctor"]);
        assert!(
            text(&o).contains("Waiting for the first event")
                || text(&o).contains("Needs your approval"),
            "{tool}: {}",
            text(&o)
        );
        let o = h.run(&["disconnect", tool]);
        assert_eq!(o.status.code(), Some(0), "{tool}: {}", text(&o));
        for f in files {
            assert_eq!(read(&h.home().join(f)), None, "{tool}: {f} is left");
        }
        // Connect again works, and uninstall deletes the files as well.
        let o = h.run(&["connect", tool, "--yes"]);
        assert_eq!(o.status.code(), Some(0), "{tool}: {}", text(&o));
        let o = h.run(&["uninstall", "--yes"]);
        assert_eq!(o.status.code(), Some(0), "{tool}: {}", text(&o));
        for f in files {
            assert_eq!(read(&h.home().join(f)), None, "{tool}: {f} is left");
        }
    }
}

/// Grok Build's terminal without its desktop app: connect writes the terminal's file only, and
/// doctor counts the tool as connected, not "Not connected" for the app that isn't there.
#[test]
fn grok_builds_terminal_alone_gets_only_its_own_file() {
    let h = Home::new("grok-terminal");
    std::fs::create_dir_all(h.home().join(".grok")).unwrap();
    let terminal = h.home().join(".grok/hooks/rondun.json");
    let desktop = h.home().join(".cursor/hooks.json");
    let o = h.run(&["connect", "grok-build", "--preview"]);
    assert_eq!(o.status.code(), Some(0), "{}", text(&o));
    assert!(text(&o).contains(".grok"), "{}", text(&o));
    assert!(!text(&o).contains(".cursor"), "{}", text(&o));
    let o = h.run(&["connect", "grok-build", "--yes"]);
    assert_eq!(o.status.code(), Some(0), "{}", text(&o));
    assert!(read(&terminal).is_some());
    assert!(
        read(&desktop).is_none(),
        "no file for a desktop app that isn't there"
    );
    assert!(!h.home().join(".cursor").exists());
    let o = h.run(&["doctor"]);
    assert!(
        text(&o).contains("Waiting for the first event"),
        "{}",
        text(&o)
    );
    assert!(!text(&o).contains(".cursor"), "{}", text(&o));
    let o = h.run(&["disconnect", "grok-build"]);
    assert_eq!(o.status.code(), Some(0), "{}", text(&o));
    assert_eq!(read(&terminal), None);
}

/// An empty settings file is a file: disconnect gives it back empty, it doesn't delete it.
#[test]
fn an_empty_settings_file_is_given_back_empty() {
    for (tool, _, files) in FRESH {
        let h = Home::new(&format!("empty-{tool}"));
        for f in files {
            h.put(f, b"");
        }
        let o = h.run(&["connect", tool, "--yes"]);
        assert_eq!(o.status.code(), Some(0), "{tool}: {}", text(&o));
        for f in files {
            assert_ne!(read(&h.home().join(f)), Some(Vec::new()), "{tool}: {f}");
        }
        let o = h.run(&["disconnect", tool]);
        assert_eq!(o.status.code(), Some(0), "{tool}: {}", text(&o));
        for f in files {
            assert_eq!(read(&h.home().join(f)), Some(Vec::new()), "{tool}: {f}");
        }
    }
}

/// Whether this test runs on Windows, without `cfg` (only `platform` may use it).
fn cfg_windows() -> bool {
    std::env::consts::OS == "windows"
}

/// In a git repository, connect shows and writes the section about project files into the files
/// the connected tools read; doctor sees it; disconnect gives every byte back.
#[test]
fn connect_in_a_repository_writes_the_instruction_section_and_disconnect_removes_it() {
    let h = Home::new("instructions");
    std::fs::create_dir_all(h.home().join(".claude")).unwrap();
    std::fs::create_dir_all(h.home().join(".codex")).unwrap();
    let repo = h.0.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let git = Command::new("git")
        .args(["init", "-q"])
        .current_dir(&repo)
        .status()
        .unwrap();
    assert!(git.success());
    let agents_md = repo.join("AGENTS.md");
    let original = b"# Agents\r\n\r\nRun the tests.\r\n".to_vec();
    std::fs::write(&agents_md, &original).unwrap();
    let claude_md = repo.join("CLAUDE.md");

    let o = h.run_in(&repo, &["connect", "--preview"]);
    let shown = text(&o);
    assert!(
        shown.contains("This repository's agent instructions"),
        "{shown}"
    );
    assert!(shown.contains("sync_file_write"), "{shown}");
    assert_eq!(read(&agents_md), Some(original.clone()));
    assert!(read(&claude_md).is_none());

    let o = h.run_in(&repo, &["connect", "--yes"]);
    assert_eq!(o.status.code(), Some(0), "{}", text(&o));
    let written = String::from_utf8(read(&agents_md).unwrap()).unwrap();
    assert!(
        written.starts_with(
            "# Agents\r\n\r\nRun the tests.\r\n\r\n<!-- rondun: project files -->\r\n"
        ),
        "{written:?}"
    );
    let claude = String::from_utf8(read(&claude_md).unwrap()).unwrap();
    assert!(claude.contains("personal/plans/<name>.md"), "{claude}");

    let o = h.run_in(&repo, &["doctor"]);
    assert!(
        text(&o).contains("AGENTS.md: has the section"),
        "{}",
        text(&o)
    );

    let o = h.run_in(&repo, &["disconnect"]);
    assert_eq!(o.status.code(), Some(0), "{}", text(&o));
    assert_eq!(read(&agents_md), Some(original));
    assert!(read(&claude_md).is_none());
}
