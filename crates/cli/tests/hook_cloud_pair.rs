//! A Claude Code cloud session without a cloud key pairs through the connector, end to end on
//! the client: the real binary, a temporary home, a checkout whose `origin` goes through the
//! sandbox's git proxy, and a small fake team server that records what it is sent.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use testkit::hooks::sample;
use testkit::server::new_id;

const BIN: &str = env!("CARGO_BIN_EXE_rondun");
const CLOUD_SESSION: &str = "session_01Test";

/// One request the fake server got.
#[derive(Clone, Debug)]
struct Got {
    method: String,
    path: String,
    secret: Option<String>,
    authorization: Option<String>,
    body: Value,
}

/// A team server that answers the key probe with `probe` (401: no key reaches it) and holds
/// every event (202).
struct Fake {
    url: String,
    got: Arc<Mutex<Vec<Got>>>,
}

impl Fake {
    fn start(probe: u16) -> Fake {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let got: Arc<Mutex<Vec<Got>>> = Arc::default();
        let seen = got.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut first = String::new();
                if reader.read_line(&mut first).is_err() {
                    continue;
                }
                let mut parts = first.split_whitespace();
                let method = parts.next().unwrap_or_default().to_owned();
                let path = parts.next().unwrap_or_default().to_owned();
                let (mut length, mut secret, mut authorization) = (0usize, None, None);
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    let (k, v) = line.split_once(':').unwrap_or((&line, ""));
                    let (k, v) = (k.trim().to_ascii_lowercase(), v.trim().to_owned());
                    if k == "content-length" {
                        length = v.parse().unwrap_or(0);
                    }
                    if k == "rondun-pair-secret" {
                        secret = Some(v);
                    } else if k == "authorization" {
                        authorization = Some(v);
                    }
                }
                let mut body = vec![0; length];
                let _ = reader.read_exact(&mut body);
                let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                let (status, answer) = if probe == 403 {
                    // A sandbox's proxy that doesn't allow the host: not the server's words.
                    (403, json!("Forbidden by the egress proxy"))
                } else if path.starts_with("/v0/cloud-key") {
                    let probe = if authorization.is_some() { 200 } else { probe };
                    (
                        probe,
                        if probe == 401 {
                            json!({"error": {"code": "signed_out", "message": "Sign in again."}})
                        } else {
                            json!({"server_time": 0})
                        },
                    )
                } else if path == format!("/v0/cloud/sessions/{CLOUD_SESSION}/events") {
                    let results: Vec<Value> = body["changes"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default()
                        .iter()
                        .map(|c| json!({"id": c["id"], "status": 202}))
                        .collect();
                    // With a cloud key (added by the proxy, or sent by the hook) the session is
                    // bound at once.
                    let keyed = probe == 200 || authorization.is_some();
                    let state = if keyed { "paired" } else { "pending" };
                    (
                        200,
                        json!({"server_time": 0, "state": state, "results": results}),
                    )
                } else {
                    (
                        404,
                        json!({"error": {"code": "not_found", "message": "Not found."}}),
                    )
                };
                seen.lock().unwrap().push(Got {
                    method,
                    path,
                    secret,
                    authorization,
                    body,
                });
                let text = answer.to_string();
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                    text.len()
                );
            }
        });
        Fake { url, got }
    }

    fn all(&self) -> usize {
        self.got.lock().unwrap().len()
    }

    fn events(&self) -> Vec<Got> {
        self.got
            .lock()
            .unwrap()
            .iter()
            .filter(|g| g.method == "POST" && g.path.contains("/v0/cloud/sessions/"))
            .cloned()
            .collect()
    }
}

struct World {
    dir: PathBuf,
    env: Vec<(String, String)>,
}

/// The sandbox's checkout: origin goes through its git proxy.
const PROXY_ORIGIN: &str = "http://local_proxy@127.0.0.1:41917/git/acme/shop";

fn git(top: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(top)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

impl World {
    fn new() -> World {
        World::with_origin(PROXY_ORIGIN)
    }

    fn with_origin(origin: &str) -> World {
        let dir = std::env::temp_dir().join(format!("rondun-hook-pair-{}", new_id()));
        std::fs::create_dir_all(dir.join("shop")).unwrap();
        std::fs::create_dir_all(dir.join("home/.rondun")).unwrap();
        let w = World {
            dir,
            env: Vec::new(),
        };
        git(&w.repo(), &["init", "-q"]);
        git(&w.repo(), &["remote", "add", "origin", origin]);
        std::fs::write(w.repo().join("README.md"), "hi\n").unwrap();
        git(&w.repo(), &["add", "-A"]);
        git(&w.repo(), &["commit", "-q", "-m", "first"]);
        w
    }

    fn repo(&self) -> PathBuf {
        self.dir.join("shop")
    }

    fn secret_file(&self) -> PathBuf {
        self.dir
            .join(format!("home/.rondun/cloud/pair-{CLOUD_SESSION}"))
    }

    /// Sends a saved Claude Code event in a cloud sandbox of `fake`; returns stdout.
    fn send(&self, fake: &Fake, name: &str) -> String {
        self.send_to(&fake.url, name)
    }

    /// `send`, to the team server at `url`.
    fn send_to(&self, url: &str, name: &str) -> String {
        let s = sample(name);
        let root = self.repo().to_string_lossy().into_owned();
        // Inside JSON text the root is written escaped: a Windows path has backslashes.
        let root_in_json = serde_json::to_string(&root).unwrap();
        let input = String::from_utf8(s.input.clone()).unwrap().replace(
            "/Users/someone/work/shop",
            &root_in_json[1..root_in_json.len() - 1],
        );
        let mut child = Command::new(BIN)
            .args(["hook", &s.event_arg, "--agent", &s.agent_flag])
            .current_dir(self.repo())
            .env_clear()
            .envs(
                ["SystemRoot", "SYSTEMROOT", "TEMP", "TMP", "PATH"]
                    .iter()
                    .filter_map(|k| Some((*k, std::env::var(k).ok()?))),
            )
            .env("RONDUN_HOME", self.dir.join("home/.rondun"))
            .env("RONDUN_SECRETS", "file")
            .env("HOME", self.dir.join("home"))
            // Windows reads the home folder from USERPROFILE.
            .env("USERPROFILE", self.dir.join("home"))
            .env("CLAUDE_CODE_REMOTE", "true")
            .env("CLAUDE_CODE_REMOTE_SESSION_ID", CLOUD_SESSION)
            .env("RONDUN_SERVER", url)
            .envs(self.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .envs(
                s.env
                    .iter()
                    .map(|(k, v)| (k.clone(), v.replace("/Users/someone/work/shop", &root))),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{name}: {:?}", out);
        String::from_utf8(out.stdout).unwrap()
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn a_session_without_a_key_is_told_to_pair_and_sends_its_events_with_the_secret() {
    let fake = Fake::start(401);
    let w = World::new();
    let out = w.send(&fake, "claude-code/session-start");
    assert!(out.contains("sync_pair"), "{out}");
    let secret = std::fs::read_to_string(w.secret_file()).unwrap();
    assert_eq!(secret.len(), 64);
    assert!(out.contains(&secret), "the agent is told the secret");
    assert!(out.contains(CLOUD_SESSION));
    let private = platform::is_private(&w.secret_file()).unwrap();
    assert_ne!(private, Some(false), "only this user reads the secret");
    let sent = fake.events();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].secret.as_deref(), Some(secret.as_str()));
    assert_eq!(sent[0].body["repository"], "github.com/acme/shop");
    assert_eq!(sent[0].body["changes"][0]["kind"], "session_event");
    assert_eq!(sent[0].body["changes"][0]["event"], "start");

    // The next event: the same secret, the queue sent was taken, so only the new event goes.
    let out = w.send(&fake, "claude-code/user-prompt-submit");
    assert!(!out.contains(&secret), "the secret is said only at a start");
    let sent = fake.events();
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert_eq!(sent[1].secret.as_deref(), Some(secret.as_str()));
    let changes = sent[1].body["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 1, "{changes:?}");
    assert_eq!(changes[0]["event"], "prompt");

    // Before an edit sends nothing; a resumed start keeps the secret.
    w.send(&fake, "claude-code/pre-tool-use-edit");
    assert_eq!(fake.events().len(), 2);
    let again = w.send(&fake, "claude-code/session-start");
    assert!(again.contains(&secret));
    assert_eq!(std::fs::read_to_string(w.secret_file()).unwrap(), secret);
}

/// A network secret: the proxy adds the cloud key to every request for the host, so the probe is
/// answered and the hook never sees the key. The session isn't paired, but its events go to the
/// same route, without a secret, and count as the key's maker's.
#[test]
fn a_cloud_key_from_the_proxy_wins_and_the_events_still_go() {
    let fake = Fake::start(200);
    let w = World::new();
    let out = w.send(&fake, "claude-code/session-start");
    assert!(!out.contains("sync_pair"), "{out}");
    assert!(!w.secret_file().exists());
    w.send(&fake, "claude-code/user-prompt-submit");
    let sent = fake.events();
    assert_eq!(sent.len(), 2, "{sent:?}");
    for g in &sent {
        assert_eq!(g.secret, None, "no secret with a key");
        assert_eq!(g.body["repository"], "github.com/acme/shop");
    }
    assert_eq!(sent[0].body["changes"][0]["event"], "start");
    assert_eq!(sent[1].body["changes"][0]["event"], "prompt");
    assert_eq!(sent[1].body["changes"].as_array().unwrap().len(), 1);
    // Before an edit sends nothing, as when pairing.
    w.send(&fake, "claude-code/pre-tool-use-edit");
    assert_eq!(fake.events().len(), 2);
}

/// The key held in the sandbox itself (`RONDUN_CLOUD_KEY`): sent as the bearer, nothing paired.
#[test]
fn a_cloud_key_in_the_sandbox_is_sent_with_the_events() {
    let fake = Fake::start(401);
    let mut w = World::new();
    w.env
        .push(("RONDUN_CLOUD_KEY".into(), "asc_testkey".into()));
    let out = w.send(&fake, "claude-code/session-start");
    assert!(!out.contains("sync_pair"), "{out}");
    assert!(!w.secret_file().exists());
    w.send(&fake, "claude-code/stop");
    let sent = fake.events();
    assert_eq!(sent.len(), 2, "{sent:?}");
    for g in &sent {
        assert_eq!(g.authorization.as_deref(), Some("Bearer asc_testkey"));
        assert_eq!(g.secret, None);
    }
    assert_eq!(sent[1].body["changes"][0]["event"], "turn_done");
}

/// An `origin` of a form rondun doesn't know: the agent is told, plainly, with the address; no
/// pairing is offered and nothing is sent, so the session never joins another repository.
#[test]
fn an_unknown_proxy_address_is_reported_and_nothing_is_sent() {
    for (fake, origin, address) in [
        (
            Fake::start(401),
            "http://local_proxy@127.0.0.1:41917/repo/acme/shop",
            "127.0.0.1/repo/acme/shop",
        ),
        (
            Fake::start(200),
            "http://local_proxy:tok@127.0.0.1:41917/git/acme",
            "127.0.0.1/git/acme",
        ),
    ] {
        let w = World::with_origin(origin);
        let out = w.send(&fake, "claude-code/session-start");
        assert!(out.contains("doesn't know"), "{out}");
        assert!(out.contains(&format!("({address})")), "{out}");
        assert!(!out.contains("tok@"), "no password is said: {out}");
        assert!(!out.contains("sync_pair"), "{out}");
        assert!(!w.secret_file().exists());
        w.send(&fake, "claude-code/user-prompt-submit");
        assert!(fake.events().is_empty(), "{:?}", fake.events());
    }
}

fn told_count(out: &str, what: &str) -> usize {
    out.matches(what).count()
}

#[test]
fn a_host_the_proxy_refuses_is_asked_for_once_and_not_tried_at_every_event() {
    let fake = Fake::start(403);
    let w = World::new();
    let out = w.send(&fake, "claude-code/session-start");
    let host = "127.0.0.1";
    assert!(
        out.contains(&format!("allow {host}")),
        "the person is asked to allow the host: {out}"
    );
    assert!(out.contains("sync_pair"), "pairing is still offered: {out}");
    assert!(
        !out.contains("Sign in"),
        "a blocked host isn't signed out: {out}"
    );
    // Pairing's probe, and the project files' own (their step asks at a start and a prompt).
    let tries = fake.all();
    assert_eq!(tries, 2, "{:?}", fake.got.lock().unwrap());
    // The next events in the wait send nothing: no events are posted while the host is blocked.
    w.send(&fake, "claude-code/post-tool-use-edit");
    w.send(&fake, "claude-code/stop");
    w.send(&fake, "claude-code/session-end");
    assert_eq!(fake.all(), tries, "{:?}", fake.got.lock().unwrap());
    assert!(fake.events().is_empty());
    // A resumed start doesn't ask again.
    let again = w.send(&fake, "claude-code/session-start");
    assert_eq!(told_count(&again, "allow 127.0.0.1"), 0, "{again}");
    assert!(again.contains("sync_pair"));
}

#[test]
fn a_host_with_no_connection_is_asked_for_too() {
    // A port nothing listens on: the connection is refused.
    let url = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}", l.local_addr().unwrap())
    };
    let w = World::new();
    let out = w.send_to(&url, "claude-code/session-start");
    assert!(out.contains("allow 127.0.0.1"), "{out}");
    assert!(out.contains("sync_pair"), "{out}");
}
