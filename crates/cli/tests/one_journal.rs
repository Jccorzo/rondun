//! One list of settings changes for the command and the core: `rondun connect` writes a
//! change, and the core's settings routes (what the desktop app calls) see it, both in the file
//! and in the store's journal.

use local_core::local::{ApiCall, Surface};
use local_core::local_routes::{LocalRoutes, MachineFacts, Setup};
use local_core::setup_journal::StoreJournal;
use rules::Millis;
use rules::session::Agent;
use serde_json::{Value, json};
use settings_writer::{Machine, RealDisk};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;

struct Home(PathBuf);

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// No repositories and no events: only the settings routes are asked.
struct NoFacts;

impl MachineFacts for NoFacts {
    fn repositories(&self) -> Result<Vec<api::local::LocalRepository>, String> {
        Ok(vec![])
    }
    fn last_event_of(&self, _: Agent) -> Result<Option<Millis>, String> {
        Ok(None)
    }
}

fn now() -> Millis {
    Millis(1_800_000_000_000)
}

/// The core's settings routes on the same folders the command uses.
fn core_routes(root: &std::path::Path) -> LocalRoutes {
    let home = root.join("home");
    let dot = root.join("as");
    LocalRoutes {
        setup: Ok(Setup {
            machine: Machine {
                home,
                windows: platform::Os::current() == platform::Os::Windows,
                command: dot
                    .join("bin")
                    .join(platform::Os::current().command_name())
                    .to_string_lossy()
                    .into_owned(),
                codex_home: None,
                claude_config_dir: None,
                opencode_dir: None,
            },
            disk: RealDisk {
                locks: dot.join("data").join("locks"),
            },
            journal: Box::new(StoreJournal {
                path: dot.join("data").join(store::FILE_NAME),
            }),
            backups: Some(dot.join("data").join("backups")),
        }),
        facts: Arc::new(NoFacts),
        now,
    }
}

fn ask(routes: &LocalRoutes, name: &str, body: Value) -> (u16, Value) {
    let r = api::routes::route(name).unwrap();
    let path = api::routes::fill(r.path, &["claude-code"]);
    let a = routes
        .answer(&ApiCall {
            method: r.method,
            path: &path,
            body: Some(&body),
            surface: Surface::App,
        })
        .unwrap();
    (a.status, a.body)
}

#[test]
fn the_core_sees_a_change_the_command_made() {
    let root = std::env::temp_dir().join(format!("as-one-journal-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let h = Home(root.clone());
    let settings = root.join("home/.claude/settings.json");
    std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
    std::fs::write(&settings, "{\n  \"theme\": \"dark\"\n}\n").unwrap();
    let routes = core_routes(&h.0);

    // The app shows the preview of connecting; then the command connects first.
    let (status, preview) = ask(
        &routes,
        "local_tool_preview",
        json!({"change": "connect", "folder": null}),
    );
    assert_eq!(status, 200, "{preview}");
    let out = Command::new(env!("CARGO_BIN_EXE_rondun"))
        .args(["connect", "claude-code", "--yes"])
        .current_dir(&h.0)
        .env("HOME", root.join("home"))
        .env("USERPROFILE", root.join("home"))
        .env("RONDUN_HOME", root.join("as"))
        .env("LOCALAPPDATA", root.join("local"))
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("CODEX_HOME")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");

    // The app's apply, with the hash it saw: the file changed, so nothing is written and the new
    // preview comes back, with nothing left to add.
    let (status, body) = ask(
        &routes,
        "local_tool_apply",
        json!({"change": "connect", "folder": null, "seen_sha256": preview["file_sha256"]}),
    );
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["error"]["code"], "stale");
    let current = &body["current"];
    assert!(
        current["lines"]
            .as_array()
            .unwrap()
            .iter()
            .all(|l| l["side"] == "same"),
        "{current}"
    );

    // The command's change is in the journal the core reads: disconnecting through the core
    // removes exactly what the command added, and the file is as it was.
    let (status, p) = ask(
        &routes,
        "local_tool_preview",
        json!({"change": "disconnect", "folder": null}),
    );
    assert_eq!(status, 200, "{p}");
    let (status, view) = ask(
        &routes,
        "local_tool_apply",
        json!({"change": "disconnect", "folder": null, "seen_sha256": p["file_sha256"]}),
    );
    assert_eq!(status, 200, "{view}");
    assert_eq!(
        std::fs::read_to_string(&settings).unwrap(),
        "{\n  \"theme\": \"dark\"\n}\n"
    );
    let journal = StoreJournal {
        path: root.join("as/data").join(store::FILE_NAME),
    };
    let rows = settings_writer::Journal::rows(&journal).unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_ne!(rows[0].state, rules::setup::SetupState::Applied, "{rows:?}");
}
