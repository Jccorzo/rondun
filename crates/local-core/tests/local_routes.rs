//! The socket's own routes, through the socket, on a real store and a temporary home: the
//! tools' settings files are previewed and written only as the person saw them, and a hook gets the
//! core's next round at once.

use api::Version;
use api::routes::route;
use api::socket::{Hello, HelloAnswer, SocketRequest};
use local_core::local_routes::{LocalRoutes, Setup};
use local_core::socket::{Connection, serve};
use local_core::stored::StoreLocal;
use rules::Millis;
use rules::session::{Agent, HookEvent};
use serde_json::{Value, json};
use settings_writer::{Machine, MemoryJournal, RealDisk};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf};

const T0: Millis = Millis(1_800_000_000_000);

fn now() -> Millis {
    T0
}

struct Temp(PathBuf);

impl Temp {
    fn new(name: &str) -> Temp {
        let dir = std::env::temp_dir().join(format!(
            "as-local-routes-{name}-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Temp(dir)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A core's socket on a store in memory, with a home that has Claude Code's folder.
struct Socket {
    temp: Temp,
    local: Arc<StoreLocal>,
    r: BufReader<ReadHalf<DuplexStream>>,
    w: WriteHalf<DuplexStream>,
    next: u64,
    /// What begins the core's next round.
    poke: Arc<tokio::sync::Notify>,
    /// The live feed's sender: the connection ends when it is dropped.
    _events: tokio::sync::broadcast::Sender<api::socket::SocketEvent>,
}

impl Socket {
    async fn open(name: &str) -> Socket {
        let temp = Temp::new(name);
        let home = temp.0.join("home");
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        let store = store::Store::open_in_memory().unwrap();
        let local = Arc::new(StoreLocal::new(store, now));
        let setup = Setup {
            machine: Machine {
                command: home
                    .join(".rondun/bin/rondun")
                    .to_string_lossy()
                    .into_owned(),
                home,
                windows: false,
                codex_home: None,
                claude_config_dir: None,
                opencode_dir: None,
            },
            disk: RealDisk {
                locks: temp.0.join("locks"),
            },
            journal: Box::new(MemoryJournal::default()),
            backups: Some(temp.0.join("backups")),
        };
        let routes = LocalRoutes {
            setup: Ok(setup),
            facts: local.clone(),
            now,
        };
        let (events_tx, events) = tokio::sync::broadcast::channel(1);
        let poke = Arc::new(tokio::sync::Notify::new());
        let (client, core_end) = tokio::io::duplex(1 << 20);
        tokio::spawn(serve(
            core_end,
            Connection {
                api: local.clone(),
                server: None,
                source: None,
                events,
                now,
                poke: Some(poke.clone()),
                routes: Some(Arc::new(routes)),
                files: None,
                me: None,
                works: Default::default(),
            },
        ));
        let (read, mut w) = tokio::io::split(client);
        let mut r = BufReader::new(read);
        send(
            &mut w,
            &Hello {
                client_version: Version::this(),
                client: "app".into(),
            },
        )
        .await;
        let hello: HelloAnswer = serde_json::from_value(line(&mut r).await).unwrap();
        assert!(hello.compatible);
        Socket {
            temp,
            local,
            r,
            w,
            next: 1,
            poke,
            _events: events_tx,
        }
    }

    fn file(&self) -> PathBuf {
        self.temp
            .0
            .join("home")
            .join(".claude")
            .join("settings.json")
    }

    /// One request by route name; the status and the body.
    async fn ask(&mut self, name: &str, values: &[&str], body: Option<Value>) -> (u16, Value) {
        let r = route(name).unwrap();
        let id = self.next;
        self.next += 1;
        send(
            &mut self.w,
            &SocketRequest {
                id,
                method: r.method,
                path: api::routes::fill(r.path, values),
                body,
            },
        )
        .await;
        loop {
            let m = line(&mut self.r).await;
            if m["type"] == "answer" && m["id"] == id {
                return (m["status"].as_u64().unwrap() as u16, m["body"].clone());
            }
        }
    }

    async fn tool(&mut self, tool: &str) -> Value {
        let (status, body) = self.ask("local_tools", &[], None).await;
        assert_eq!(status, 200, "{body}");
        body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["tool"] == tool)
            .cloned()
            .unwrap()
    }

    async fn preview(&mut self, change: &str) -> (u16, Value) {
        self.ask(
            "local_tool_preview",
            &["claude-code"],
            Some(json!({"change": change, "folder": null})),
        )
        .await
    }

    async fn apply(&mut self, change: &str, seen: &Value) -> (u16, Value) {
        self.ask(
            "local_tool_apply",
            &["claude-code"],
            Some(json!({"change": change, "folder": null, "seen_sha256": seen})),
        )
        .await
    }
}

async fn line(r: &mut (impl AsyncBufReadExt + Unpin)) -> Value {
    let mut s = String::new();
    r.read_line(&mut s).await.unwrap();
    serde_json::from_str(&s).unwrap()
}

async fn send(w: &mut (impl AsyncWriteExt + Unpin), v: &impl serde::Serialize) {
    let mut bytes = serde_json::to_vec(v).unwrap();
    bytes.push(b'\n');
    w.write_all(&bytes).await.unwrap();
}

fn added(preview: &Value) -> usize {
    preview["lines"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|l| l["side"] == "added")
        .count()
}

#[tokio::test]
async fn the_tools_are_listed_with_what_was_found() {
    let mut s = Socket::open("tools").await;
    let (status, body) = s.ask("local_tools", &[], None).await;
    assert_eq!(status, 200, "{body}");
    let tools: Vec<&str> = body["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["tool"].as_str().unwrap())
        .collect();
    assert_eq!(
        tools,
        ["claude-code", "antigravity", "codex", "cursor", "opencode"]
    );
    let claude = s.tool("claude-code").await;
    assert_eq!(claude["found"], true);
    assert_eq!(claude["connection"], "not_connected");
    assert_eq!(claude["file"], s.file().to_string_lossy().as_ref());
    assert_eq!(s.tool("codex").await["found"], false);
}

#[tokio::test]
async fn connect_as_previewed_then_an_event_makes_it_connected_and_disconnect_removes_it() {
    let mut s = Socket::open("connect").await;
    std::fs::write(s.file(), "{\n  \"theme\": \"dark\"\n}\n").unwrap();
    let (status, p) = s.preview("connect").await;
    assert_eq!(status, 200, "{p}");
    assert!(added(&p) > 0, "{p}");
    assert_eq!(p["file_sha256"].as_str().unwrap().len(), 64);
    assert!(p["backup"].is_string(), "{p}");
    // Previewing writes nothing.
    assert_eq!(
        std::fs::read_to_string(s.file()).unwrap(),
        "{\n  \"theme\": \"dark\"\n}\n"
    );
    let (status, view) = s.apply("connect", &p["file_sha256"]).await;
    assert_eq!(status, 200, "{view}");
    assert_eq!(view["connection"], "waiting_first_event");
    let text = std::fs::read_to_string(s.file()).unwrap();
    assert!(text.contains("rondun") && text.contains("theme"), "{text}");

    // A hook event after the change: connected.
    let mut event = store::Event {
        // Keyed by its remote: the folder comes from the checkout the event names.
        root_key: "github.com/acme/shop".into(),
        repository_name: "shop".into(),
        agent: api::Word(Agent::ClaudeCode),
        external_id: "conv-1".into(),
        parent_id: None,
        event: api::Word(HookEvent::Start),
        reason: None,
        attended: None,
        at: T0.0 + 1,
        seq: 1,
        paths: vec![],
        tool_digests: vec![],
        title: None,
        repeat_key: None,
        ran_shell: false,
        carries_context: true,
        takes_waiting: true,
        transcript_path: None,
        prompt: None,
        folder: Some("/work/shop".into()),
        limit_resets_at: None,
        tool: None,
    };
    event.at = T0.0 + 1;
    s.local.with(|st, _| st.apply_event(&event, T0)).unwrap();
    assert_eq!(s.tool("claude-code").await["connection"], "connected");

    // The repository the event named, with its folder.
    let (status, body) = s.ask("local_repositories", &[], None).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["repositories"][0]["folder"], "/work/shop");
    assert_eq!(body["repositories"][0]["repository"]["name"], "shop");

    let (status, p) = s.preview("disconnect").await;
    assert_eq!(status, 200, "{p}");
    assert!(
        p["lines"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l["side"] == "removed")
    );
    let (status, view) = s.apply("disconnect", &p["file_sha256"]).await;
    assert_eq!(status, 200, "{view}");
    assert_eq!(view["connection"], "not_connected");
    assert_eq!(
        std::fs::read_to_string(s.file()).unwrap(),
        "{\n  \"theme\": \"dark\"\n}\n"
    );
}

#[tokio::test]
async fn a_file_changed_after_the_preview_is_not_written_and_the_new_preview_comes_back() {
    let mut s = Socket::open("stale").await;
    std::fs::write(s.file(), "{}\n").unwrap();
    let (_, p) = s.preview("connect").await;
    std::fs::write(s.file(), "{\"model\": \"opus\"}\n").unwrap();
    let (status, body) = s.apply("connect", &p["file_sha256"]).await;
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["error"]["code"], "stale");
    let current = &body["current"];
    assert_ne!(current["file_sha256"], p["file_sha256"]);
    assert!(
        current["lines"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l["text"].as_str().unwrap().contains("opus")),
        "{current}"
    );
    assert_eq!(
        std::fs::read_to_string(s.file()).unwrap(),
        "{\"model\": \"opus\"}\n"
    );
    // The new preview, as seen, applies.
    let (status, _) = s.apply("connect", &current["file_sha256"]).await;
    assert_eq!(status, 200);
    // A file created after a preview of none is changed too.
    let mut s = Socket::open("stale-new").await;
    let (_, p) = s.preview("connect").await;
    assert!(p["file_sha256"].is_null(), "{p}");
    assert!(p["backup"].is_null(), "{p}");
    std::fs::write(s.file(), "{}\n").unwrap();
    let (status, _) = s.apply("connect", &p["file_sha256"]).await;
    assert_eq!(status, 409);
    assert_eq!(std::fs::read_to_string(s.file()).unwrap(), "{}\n");
}

#[tokio::test]
async fn a_file_that_isnt_json_is_refused_as_bad_input() {
    let mut s = Socket::open("not-json").await;
    std::fs::write(s.file(), "{ not json").unwrap();
    let (status, body) = s.preview("connect").await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["error"]["code"], "bad_input");
    let (status, _) = s.apply("connect", &Value::Null).await;
    assert_eq!(status, 400);
    assert_eq!(std::fs::read_to_string(s.file()).unwrap(), "{ not json");
}

#[tokio::test]
async fn a_project_file_and_an_unknown_tool_are_refused() {
    let mut s = Socket::open("refused").await;
    let (status, body) = s
        .ask(
            "local_tool_preview",
            &["claude-code"],
            Some(json!({"change": "connect", "folder": "/work/shop"})),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(
        body["error"]["message"],
        local_core::local_routes::project_file_refused("/work/shop"),
        "the person reads why, not a bare refusal"
    );
    let (status, _) = s
        .ask(
            "local_tool_preview",
            &["vim"],
            Some(json!({"change": "connect", "folder": null})),
        )
        .await;
    assert_eq!(status, 404);
}

#[tokio::test]
async fn a_round_that_is_asked_for_begins_at_once() {
    let mut s = Socket::open("sync").await;
    let (status, body) = s.ask("local_sync", &[], None).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["server_time"], T0.0);
    let begins = std::time::Duration::from_secs(5);
    let began = tokio::time::timeout(begins, s.poke.notified()).await;
    assert!(began.is_ok());
}
