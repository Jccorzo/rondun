//! A Claude Code cloud session without a cloud key pairs through the connector, end to end on
//! the client: the real binary, a temporary home, a checkout whose `origin` goes through the
//! sandbox's git proxy, and a small fake team server that records what it is sent.

use api::delivery::LISTED_MAX;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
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
    messages: Arc<Mutex<Messages>>,
}

/// One message, as the server has it.
struct Message {
    id: String,
    kind: &'static str,
    /// The session it was sent to by its name. `None`: to everyone.
    to: Option<String>,
    body: String,
    sent_at: i64,
}

/// What the fake server knows of messages, and how it fails.
#[derive(Default)]
struct Messages {
    /// What the sessions hear that haven't been shown it. `None`: a server from before messages.
    waiting: Option<Vec<Message>>,
    /// `(session, id)`, in the order of the reports.
    shown: Vec<(String, String)>,
    /// Messages by name that a session may have heard which didn't tell everything: they are listed
    /// to no other one.
    unsure: Vec<&'static str>,
    /// The next requests get no answer.
    lose_answers: usize,
    /// The next requests that report something get no answer, and the report is lost.
    lose_reports: usize,
    /// How long every answer takes.
    slow: Duration,
}

impl Messages {
    /// The answer's `messages`, or `None` when the answer is lost.
    fn answer(&mut self, body: &Value) -> Option<Option<Value>> {
        let shown = body["shown"].as_array().cloned().unwrap_or_default();
        if !shown.is_empty() && self.lose_reports > 0 {
            self.lose_reports -= 1;
            return None;
        }
        let session = body["session"].as_str();
        for id in shown.iter().filter_map(|id| id.as_str()) {
            let session = session.expect("a report names its session");
            self.shown.push((session.to_owned(), id.to_owned()));
        }
        if self.lose_answers > 0 {
            self.lose_answers -= 1;
            return None;
        }
        let (Some(waiting), Some(session)) = (&self.waiting, session) else {
            return Some(None);
        };
        // One by name is listed to the next session of the conversation too, as long as no session
        // reported it. For a real server the rule is `rules::message::surely_unheard`.
        let was_shown = |m: &&Message| {
            let by_name_to_another = m.to.as_ref().is_some_and(|to| to != session);
            self.shown
                .iter()
                .any(|(by, id)| *id == m.id && (by_name_to_another || by == session))
        };
        let is_sure = |m: &&Message| {
            m.to.as_ref().is_none_or(|to| to == session) || !self.unsure.contains(&m.id.as_str())
        };
        let listed = waiting
            .iter()
            .filter(|m| !was_shown(m) && is_sure(m))
            // The oldest, as the real server does.
            .take(LISTED_MAX)
            .map(|m| {
                let mut view = json!({"id": m.id, "kind": m.kind, "word": "sent",
                       "from_person": {"id": "u-1", "name": "Bob"}, "body": m.body,
                       "created_at": m.sent_at, "actions": []});
                if m.kind == "question" {
                    view["word"] = json!("waiting");
                    view["due_at"] = json!(m.sent_at + 3_600_000);
                }
                if let Some(to) = &m.to {
                    view["to_session"] = json!(to);
                }
                view
            })
            .collect();
        Some(Some(listed))
    }
}

fn now_ms() -> i64 {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    i64::try_from(since.unwrap().as_millis()).unwrap()
}

impl Fake {
    fn start(probe: u16) -> Fake {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let got: Arc<Mutex<Vec<Got>>> = Arc::default();
        let seen = got.clone();
        let messages: Arc<Mutex<Messages>> = Arc::default();
        let inbox = messages.clone();
        std::thread::spawn(move || {
            // Each connection on its own: a slow answer holds up no other request.
            for stream in listener.incoming().flatten() {
                let (seen, inbox) = (seen.clone(), inbox.clone());
                std::thread::spawn(move || answer(stream, probe, &seen, &inbox));
            }
        });
        Fake { url, got, messages }
    }

    /// A server that delivers messages, with these waiting for whoever asks.
    fn with_messages(waiting: &[(&str, &str)]) -> Fake {
        let fake = Fake::start(200);
        fake.inbox(|m| m.waiting = Some(vec![]));
        for (id, body) in waiting {
            fake.message(id, body);
        }
        fake
    }

    fn inbox<T>(&self, f: impl FnOnce(&mut Messages) -> T) -> T {
        f(&mut self.messages.lock().unwrap())
    }

    fn message(&self, id: &str, body: &str) {
        self.message_of(id, body, now_ms());
    }

    fn message_of(&self, id: &str, body: &str, sent_at: i64) {
        self.add("notice", None, id, body, sent_at);
    }

    /// A message to a session by its name.
    fn message_to(&self, session: &str, kind: &'static str, id: &str, body: &str) {
        self.add(kind, Some(session.to_owned()), id, body, now_ms());
    }

    fn add(&self, kind: &'static str, to: Option<String>, id: &str, body: &str, sent_at: i64) {
        let one = Message {
            id: id.to_owned(),
            kind,
            to,
            body: body.to_owned(),
            sent_at,
        };
        self.inbox(|m| m.waiting.as_mut().unwrap().push(one));
    }

    /// The session that asked for its messages last.
    fn last_to_ask(&self) -> String {
        let events = self.events();
        let mut asked = events
            .iter()
            .rev()
            .filter_map(|g| g.body["session"].as_str());
        asked.next().expect("a session asked").to_owned()
    }

    /// `n` long notices, `m-0` the oldest, a minute apart until a minute ago.
    fn backlog(&self, n: usize) {
        for i in 0..n {
            let sent_at = now_ms() - (n - i) as i64 * 60_000;
            self.message_of(&format!("m-{i}"), &old(i), sent_at);
        }
    }

    fn shown(&self) -> Vec<String> {
        self.inbox(|m| m.shown.iter().map(|(_, id)| id.clone()).collect())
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

/// Answers one request to the fake server.
fn answer(mut stream: TcpStream, probe: u16, seen: &Mutex<Vec<Got>>, inbox: &Mutex<Messages>) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut first = String::new();
    if reader.read_line(&mut first).is_err() {
        return;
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
        let mut answer = json!({"server_time": 0, "state": state, "results": results});
        let (slow, listed) = {
            let mut inbox = inbox.lock().unwrap();
            let listed = if keyed {
                inbox.answer(&body)
            } else {
                Some(None)
            };
            (inbox.slow, listed)
        };
        std::thread::sleep(slow);
        let Some(listed) = listed else {
            seen.lock().unwrap().push(Got {
                method,
                path,
                secret,
                authorization,
                body,
            });
            return;
        };
        if let Some(listed) = listed {
            answer["messages"] = listed;
        }
        (200, answer)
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

    /// The time a hook has to print the messages it took (`rules::message::GIVING_FOR`) has passed.
    fn giving_is_over(&self) {
        let mut folders = vec![self.dir.join("home")];
        let store = loop {
            let folder = folders.pop().expect("the sandbox has a store");
            let here = folder.join(store::FILE_NAME);
            if here.is_file() {
                break here;
            }
            let inside = std::fs::read_dir(folder).unwrap().flatten();
            folders.extend(inside.map(|f| f.path()).filter(|p| p.is_dir()));
        };
        let db = rusqlite::Connection::open(store).unwrap();
        db.busy_timeout(Duration::from_secs(5)).unwrap();
        let changed = db.execute(
            "UPDATE message_deliveries SET giving_until = 0 WHERE state = 'giving'",
            [],
        );
        assert_eq!(changed.unwrap(), 1);
    }

    /// A missed request makes the hook wait before it asks again. That wait is over.
    fn asks_again(&self) {
        let file = format!("home/.rondun/cloud/pair-{CLOUD_SESSION}.state");
        let file = self.dir.join(file);
        let text = std::fs::read_to_string(&file).unwrap();
        let mut state: Value = serde_json::from_str(&text).unwrap();
        assert!(state["quiet_until"].is_i64(), "{state}");
        state["quiet_until"] = Value::Null;
        std::fs::write(&file, state.to_string()).unwrap();
    }

    /// Sends a saved Claude Code event in a cloud sandbox of `fake`; returns stdout.
    fn send(&self, fake: &Fake, name: &str) -> String {
        self.send_to(&fake.url, name)
    }

    /// `send`, to the team server at `url`.
    fn send_to(&self, url: &str, name: &str) -> String {
        let out = self.spawn(url, name).wait_with_output().unwrap();
        assert!(out.status.success(), "{name}: {:?}", out);
        String::from_utf8(out.stdout).unwrap()
    }

    /// Starts the hook with a saved event. Each prompt and each batch of tools is a new one: the
    /// tool's ids of them are.
    fn spawn(&self, url: &str, name: &str) -> Child {
        self.spawn_changed(url, name, |_| {})
    }

    /// The agent sent notice `id` through the connector, and the hook after that tool runs.
    fn sent_notice(&self, fake: &Fake, id: &str, body: &str) -> String {
        let hook = self.spawn_changed(&fake.url, SENT, |input| {
            let call = &mut input["tool_calls"][0];
            let answer = call["tool_response"].as_str().unwrap();
            let mut answer: Value = serde_json::from_str(answer).unwrap();
            (answer["id"], answer["body"]) = (json!(id), json!(body));
            call["tool_input"]["body"] = json!(body);
            call["tool_response"] = json!(answer.to_string());
        });
        let out = hook.wait_with_output().unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    /// [`World::spawn`], with `change` made to the event.
    fn spawn_changed(&self, url: &str, name: &str, change: impl FnOnce(&mut Value)) -> Child {
        let s = sample(name);
        let root = self.repo().to_string_lossy().into_owned();
        // Inside JSON text the root is written escaped: a Windows path has backslashes.
        let root_in_json = serde_json::to_string(&root).unwrap();
        let input = String::from_utf8(s.input.clone()).unwrap().replace(
            "/Users/someone/work/shop",
            &root_in_json[1..root_in_json.len() - 1],
        );
        let mut input: Value = serde_json::from_str(&input).unwrap();
        if input.get("prompt_id").is_some() {
            input["prompt_id"] = json!(new_id());
        }
        let calls = input.get_mut("tool_calls").and_then(Value::as_array_mut);
        for call in calls.into_iter().flatten() {
            call["tool_use_id"] = json!(new_id());
        }
        change(&mut input);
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
            .write_all(input.to_string().as_bytes())
            .unwrap();
        child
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

const PROMPT: &str = "claude-code/user-prompt-submit";

/// A message sent while the session was idle is given at its very next prompt, marked as others'
/// words, once, and reported with the next event. An edit's check and a subagent's tools give nothing,
/// and a subagent's don't ask the server either.
#[test]
fn a_message_reaches_the_agent_at_its_next_prompt_and_is_then_reported() {
    let fake = Fake::with_messages(&[]);
    let w = World::new();
    w.send(&fake, "claude-code/session-start");
    fake.message("m-1", "The tests moved to ./check.");
    for tool in [
        "claude-code/pre-tool-use-edit",
        "claude-code/post-tool-batch-subagent",
        "claude-code/post-tool-batch-subagent",
    ] {
        let out = w.send(&fake, tool);
        assert!(!out.contains("The tests moved"), "{tool}: {out}");
    }
    let asked = |g: &Got| g.body.get("session").is_some();
    assert_eq!(fake.events().iter().filter(|g| asked(g)).count(), 1);
    assert!(fake.shown().is_empty());
    let out = w.send(&fake, PROMPT);
    assert_eq!(
        told_count(&out, "> The tests moved to ./check."),
        1,
        "{out}"
    );
    assert!(out.contains("not from your person"), "{out}");
    assert!(
        fake.shown().is_empty(),
        "the tool may still drop the answer"
    );
    for again in [PROMPT, "claude-code/stop", PROMPT] {
        assert!(!w.send(&fake, again).contains("The tests moved"));
        assert_eq!(fake.shown(), ["m-1"], "reported with the next event, once");
    }
}

#[test]
fn a_message_that_waits_at_the_start_is_given_there() {
    let fake = Fake::with_messages(&[("m-1", "The build is red.")]);
    let w = World::new();
    let out = w.send(&fake, "claude-code/session-start");
    assert!(out.contains("> The build is red."), "{out}");
    assert!(!w.send(&fake, PROMPT).contains("The build is red"));
    assert_eq!(fake.shown(), ["m-1"]);
}

/// Whatever is lost on the way, the agent gets the message once.
#[test]
fn a_lost_answer_or_report_gives_the_message_once() {
    let fake = Fake::with_messages(&[]);
    let w = World::new();
    w.send(&fake, "claude-code/session-start");
    fake.message("m-1", "The tests moved.");
    fake.inbox(|m| m.lose_answers = 1);
    // Lost before the answer; the same request after it is answered, too late for this prompt.
    let out = w.send(&fake, PROMPT);
    assert!(!out.contains("The tests moved"), "{out}");
    let out = w.send(&fake, PROMPT);
    assert_eq!(told_count(&out, "> The tests moved."), 1, "{out}");

    // The report is lost: it goes again with a later event, and the message isn't given again.
    let fake = Fake::with_messages(&[("m-2", "And the docs.")]);
    let w = World::new();
    fake.inbox(|m| m.lose_reports = 1);
    let out = w.send(&fake, "claude-code/session-start");
    assert_eq!(told_count(&out, "> And the docs."), 1, "{out}");
    assert_eq!(w.send(&fake, BATCH), "");
    assert!(fake.shown().is_empty());
    w.asks_again();
    let out = w.send(&fake, PROMPT);
    assert!(!out.contains("And the docs"), "{out}");
    assert_eq!(fake.shown(), ["m-2"]);
}

/// A server from before messages: the events go as they always did, and nothing is said.
#[test]
fn an_old_server_gets_the_same_events() {
    let fake = Fake::start(200);
    let w = World::new();
    w.send(&fake, "claude-code/session-start");
    let out = w.send(&fake, PROMPT);
    assert!(!out.contains("not from your person"), "{out}");
    let sent = fake.events();
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert!(sent.iter().all(|g| g.body.get("shown").is_none()));
}

/// A slow server holds a prompt up for a moment only, and a message that is here already is
/// given all the same.
#[test]
fn a_slow_server_does_not_hold_the_prompt_up() {
    let fake = Fake::with_messages(&[]);
    let w = World::new();
    w.send(&fake, "claude-code/session-start");
    fake.message("m-1", "The tests moved.");
    w.send(&fake, "claude-code/stop");
    fake.inbox(|m| m.slow = Duration::from_secs(8));
    let started = Instant::now();
    let mut hook = w.spawn(&fake.url, PROMPT);
    // The answer is printed in one piece; the hook goes on after it.
    let mut out = vec![0; 1 << 16];
    let n = hook.stdout.as_mut().unwrap().read(&mut out).unwrap();
    let took = started.elapsed();
    let out = String::from_utf8_lossy(&out[..n]).into_owned();
    assert!(out.contains("> The tests moved."), "{out}");
    assert!(took < Duration::from_secs(5), "{took:?}");
    assert!(hook.wait().unwrap().success());
}

const BATCH: &str = "claude-code/post-tool-batch-bash";
const SENT: &str = "claude-code/post-tool-batch-sync-message";

/// Claude Code drops what a hook printed when it stops that hook: the person stops the turn, or the
/// hook's time is over. The message in it is still unread then, for the store and for the server,
/// and the agent gets it later.
#[test]
fn a_hook_the_tool_stops_after_it_printed_loses_no_message() {
    for event in [PROMPT, BATCH] {
        let fake = Fake::with_messages(&[]);
        let w = World::new();
        w.send(&fake, "claude-code/session-start");
        fake.message("m-1", "The tests moved.");
        w.send(&fake, "claude-code/stop");
        // The hook waits for the server after its answer.
        fake.inbox(|m| m.slow = Duration::from_secs(3));
        let mut hook = w.spawn(&fake.url, event);
        let mut out = vec![0; 1 << 16];
        let n = hook.stdout.as_mut().unwrap().read(&mut out).unwrap();
        let out = String::from_utf8_lossy(&out[..n]).into_owned();
        assert!(out.contains("> The tests moved."), "{event}: {out}");
        std::thread::sleep(Duration::from_millis(300));
        hook.kill().unwrap();
        hook.wait().unwrap();
        fake.inbox(|m| m.slow = Duration::ZERO);
        // Until its time to print is over, the message counts as being given.
        w.giving_is_over();
        let out = w.send(&fake, BATCH);
        assert_eq!(told_count(&out, "> The tests moved."), 1, "{event}: {out}");
        assert!(fake.shown().is_empty(), "{event}");
        assert_eq!(w.send(&fake, BATCH), "", "{event}");
        assert_eq!(fake.shown(), ["m-1"], "{event}");
    }
}

/// The text of old message `i`: about ten of them fill an answer.
fn old(i: usize) -> String {
    format!("Old news {i}. {}", "x".repeat(800))
}

/// Which of the first `n` old messages are in a hook's answer.
fn old_ones(out: &str, n: usize) -> Vec<usize> {
    (0..n)
        .filter(|i| out.contains(&format!("> Old news {i}. ")))
        .collect()
}

/// A sandbox that sleeps closes the session, and the next message opens the conversation again:
/// for rondun a new session. Its agent still has what it was given before.
#[test]
fn a_session_that_comes_back_gets_only_what_it_was_not_given() {
    const N: usize = 25;
    let fake = Fake::with_messages(&[]);
    fake.backlog(N);
    let w = World::new();
    let mut given = old_ones(&w.send(&fake, "claude-code/session-start"), N);
    while given.len() < N {
        let page = old_ones(&w.send(&fake, PROMPT), N);
        assert!(!page.is_empty(), "{given:?}");
        given.extend(page);
    }
    given.sort();
    assert_eq!(given, (0..N).collect::<Vec<_>>(), "each once");
    for round in 0..2 {
        w.send(&fake, "claude-code/session-end");
        let new = format!("News {round} while it slept.");
        fake.message(&format!("n-{round}"), &new);
        let out = w.send(&fake, "claude-code/session-start");
        assert_eq!(old_ones(&out, N), [0; 0], "{out}");
        assert!(out.contains(&format!("> {new}")), "{out}");
        for event in [PROMPT, BATCH, PROMPT] {
            assert_eq!(told_count(&w.send(&fake, event), "> "), 0, "{event}");
        }
    }
}

/// What the conversation wasn't given yet still waits after it comes back.
#[test]
fn a_session_that_comes_back_still_gets_the_rest() {
    const N: usize = 25;
    let fake = Fake::with_messages(&[]);
    fake.backlog(N);
    let w = World::new();
    let mut given = old_ones(&w.send(&fake, "claude-code/session-start"), N);
    assert!(given.len() < N);
    w.send(&fake, "claude-code/session-end");
    for event in ["claude-code/session-start", PROMPT, BATCH, BATCH, PROMPT] {
        given.extend(old_ones(&w.send(&fake, event), N));
    }
    given.sort();
    assert_eq!(given, (0..N).collect::<Vec<_>>(), "each once");
}

/// A sandbox sleeps, and a message was sent by name to the session that is over then. The server
/// lists it to the conversation's next session, as it is: it still names the one it was sent to.
/// The agent gets it there, once, and that session says so in its own name.
#[test]
fn a_message_to_the_session_before_is_heard_once() {
    const START: &str = "claude-code/session-start";
    const STOP: &str = "claude-code/stop";
    const END: &str = "claude-code/session-end";
    let told = |out: &str| {
        (
            told_count(out, "> The tests moved."),
            told_count(out, "> Which port?"),
        )
    };
    // Sent before the turn's end, whose answer brings it when nothing can give it any more; while
    // the session rests; while its sandbox sleeps.
    for before in [STOP, END, START] {
        let fake = Fake::with_messages(&[]);
        let w = World::new();
        w.send(&fake, START);
        let first = fake.last_to_ask();
        w.send(&fake, PROMPT);
        let mut out = String::new();
        for event in [STOP, END, START] {
            assert_eq!(told(&out), (0, 0), "{before}: {out}");
            if event == before {
                fake.message_to(&first, "notice", "m-1", "The tests moved.");
                fake.message_to(&first, "question", "m-2", "Which port?");
            }
            out = w.send(&fake, event);
        }
        assert_eq!(told(&out), (1, 1), "{before}: {out}");
        assert!(out.contains("call sync_answer"), "{before}: {out}");
        let second = fake.last_to_ask();
        assert_ne!(second, first, "{before}");
        // Not again, by this session or the one after it.
        for event in [PROMPT, BATCH, STOP, END, START, PROMPT, BATCH] {
            let out = w.send(&fake, event);
            assert_eq!(told(&out), (0, 0), "{before}, {event}: {out}");
        }
        assert_ne!(fake.last_to_ask(), second, "{before}");
        let mut shown = fake.inbox(|m| m.shown.clone());
        shown.sort_by(|a, b| a.1.cmp(&b.1));
        let by_second = |id: &str| (second.clone(), id.to_owned());
        assert_eq!(shown, [by_second("m-1"), by_second("m-2")], "{before}");
    }
}

/// The agent got two messages by name, and then no request reached the team server until the sandbox
/// slept. The conversation's next session says what it was given, once, and hears nothing twice.
#[test]
fn the_next_session_reports_what_the_one_before_could_not() {
    const START: &str = "claude-code/session-start";
    const STOP: &str = "claude-code/stop";
    const END: &str = "claude-code/session-end";
    let fake = Fake::with_messages(&[]);
    let w = World::new();
    w.send(&fake, START);
    let first = fake.last_to_ask();
    fake.message_to(&first, "notice", "m-1", "The tests moved.");
    fake.message_to(&first, "question", "m-2", "Which port?");
    let mut given = w.send(&fake, PROMPT);
    fake.inbox(|m| {
        m.lose_reports = usize::MAX;
        m.unsure = vec!["m-1", "m-2"];
    });
    for event in [BATCH, STOP, END] {
        given.push_str(&w.send(&fake, event));
    }
    assert!(fake.shown().is_empty());
    fake.inbox(|m| m.lose_reports = 0);
    w.asks_again();
    for event in [START, PROMPT, BATCH, STOP, END, START, PROMPT] {
        given.push_str(&w.send(&fake, event));
        assert_eq!(
            fake.shown().len(),
            2,
            "with the first request after {event}"
        );
    }
    assert_eq!(told_count(&given, "> The tests moved."), 1, "{given}");
    assert_eq!(told_count(&given, "> Which port?"), 1, "{given}");
    let shown = fake.inbox(|m| m.shown.clone());
    let ids: Vec<&str> = shown.iter().map(|(_, id)| id.as_str()).collect();
    assert_eq!(ids, ["m-1", "m-2"], "each once");
    assert!(shown.iter().all(|(session, _)| *session != first));
}

/// A message that comes while old ones still wait is in the very next answer.
#[test]
fn a_new_message_does_not_wait_behind_old_ones() {
    const N: usize = 40;
    let fake = Fake::with_messages(&[]);
    fake.backlog(N);
    let w = World::new();
    let first = old_ones(&w.send(&fake, "claude-code/session-start"), N);
    assert!(first.contains(&(N - 1)) && !first.contains(&0), "{first:?}");
    fake.message("m-new", "The build is red.");
    let out = w.send(&fake, PROMPT);
    assert!(out.contains("> The build is red."), "{out}");
    assert!(out.contains("older messages wait"), "{out}");
    let mut given = [first, old_ones(&out, N)].concat();
    // A long turn: the rest comes after its tools.
    for _ in 0..5 {
        given.extend(old_ones(&w.send(&fake, BATCH), N));
    }
    given.sort();
    assert_eq!(given, (0..N).collect::<Vec<_>>(), "each once");
}

/// The connector doesn't tell the server which session sends, so the server lists a session's own
/// notice for it too. The agent doesn't get it back, and it isn't reported as shown: only its
/// sender has read it.
#[test]
fn a_session_does_not_get_its_own_notice_back() {
    let (id, body) = (new_id(), "The tests moved to ./check.");
    let fake = Fake::with_messages(&[]);
    let w = World::new();
    w.send(&fake, "claude-code/session-start");
    fake.message(&id, body);
    fake.message("m-1", "The build is red.");
    let mut out = w.sent_notice(&fake, &id, body);
    for event in [
        BATCH,
        PROMPT,
        "claude-code/session-end",
        "claude-code/session-start",
        PROMPT,
    ] {
        out.push_str(&w.send(&fake, event));
    }
    assert_eq!(told_count(&out, "> The build is red."), 1, "{out}");
    assert_eq!(told_count(&out, body), 0, "{out}");
    // By both sessions of the conversation.
    assert_eq!(fake.shown(), ["m-1", "m-1"]);
}

/// The server lists the 50 oldest messages. A session that sent that many itself still hears what
/// others write: its own ones make room for it.
#[test]
fn a_session_that_sent_many_notices_still_hears_others() {
    let fake = Fake::with_messages(&[]);
    let w = World::new();
    w.send(&fake, "claude-code/session-start");
    let mut out = String::new();
    for i in 0..LISTED_MAX {
        let (id, body) = (new_id(), format!("Own words {i}."));
        fake.message(&id, &body);
        out.push_str(&w.sent_notice(&fake, &id, &body));
    }
    fake.message("m-1", "The build is red.");
    for event in [BATCH, BATCH, PROMPT] {
        out.push_str(&w.send(&fake, event));
    }
    assert_eq!(told_count(&out, "> The build is red."), 1, "{out}");
    assert_eq!(told_count(&out, "Own words"), 0, "{out}");
}

/// A message sent during a long turn: the request after one tool brings it, and the next tool's
/// answer gives it, once. The event after that reports it. No event sends more than one request,
/// and none goes before a tool's answer.
#[test]
fn a_message_sent_during_a_long_turn_is_given_after_a_later_tool() {
    let fake = Fake::with_messages(&[]);
    let w = World::new();
    w.send(&fake, "claude-code/session-start");
    w.send(&fake, PROMPT);
    w.send(&fake, BATCH);
    fake.message("m-1", "The tests moved to ./check.");
    let before = fake.events().len();
    let out = w.send(&fake, BATCH);
    assert_eq!(out, "", "it isn't here yet, and the tool doesn't wait");
    assert_eq!(fake.events().len(), before + 1);
    assert!(fake.shown().is_empty());
    // A subagent's tool in between leaves it.
    let out = w.send(&fake, "claude-code/post-tool-batch-subagent");
    assert_eq!(out, "");
    let out = w.send(&fake, BATCH);
    assert!(out.contains("> The tests moved to ./check."), "{out}");
    assert!(out.contains("not from your person"), "{out}");
    assert_eq!(fake.events().len(), before + 3, "one request an event");
    for again in [BATCH, PROMPT, BATCH] {
        assert!(!w.send(&fake, again).contains("The tests moved"));
        assert_eq!(fake.shown(), ["m-1"], "reported with the next event, once");
    }
}

/// The start that Claude Code sends when a subagent compacts neither asks the server for messages
/// nor gives one that is here: it waits for the session's agent.
#[test]
fn a_compacting_subagent_neither_asks_for_nor_gets_a_message() {
    let fake = Fake::with_messages(&[]);
    let w = World::new();
    w.send(&fake, "claude-code/session-start");
    fake.message("m-1", "The tests moved.");
    w.send(&fake, BATCH);
    let asked = || {
        let events = fake.events();
        let asks = events.iter().filter(|g| g.body.get("session").is_some());
        asks.count()
    };
    let before = asked();
    let out = w.send(&fake, "claude-code/session-start-subagent-compact");
    assert!(!out.contains("The tests moved"), "{out}");
    assert_eq!(asked(), before);
    assert!(fake.shown().is_empty());
    assert!(w.send(&fake, BATCH).contains("> The tests moved."));
    assert_eq!(w.send(&fake, BATCH), "");
    assert_eq!(fake.shown(), ["m-1"]);
}

/// When the session's own conversation compacts, its agent gets what waits at that start.
#[test]
fn a_compacting_session_gets_its_message() {
    let fake = Fake::with_messages(&[]);
    let w = World::new();
    w.send(&fake, "claude-code/session-start");
    fake.message("m-1", "The tests moved.");
    let out = w.send(&fake, "claude-code/session-start-compact");
    assert!(out.contains("> The tests moved."), "{out}");
    assert!(!w.send(&fake, BATCH).contains("The tests moved"));
    assert_eq!(fake.shown(), ["m-1"]);
}

/// A slow server never holds a tool up: the answer, with a message that is here already, comes at
/// once, and the hook ends before Claude Code stops it (after 5 seconds) and drops what it
/// printed.
#[test]
fn a_slow_server_does_not_hold_a_tool_up() {
    let fake = Fake::with_messages(&[]);
    let w = World::new();
    w.send(&fake, "claude-code/session-start");
    fake.message("m-1", "The tests moved.");
    w.send(&fake, BATCH);
    fake.inbox(|m| m.slow = Duration::from_secs(8));
    let started = Instant::now();
    let mut hook = w.spawn(&fake.url, BATCH);
    let mut out = vec![0; 1 << 16];
    let n = hook.stdout.as_mut().unwrap().read(&mut out).unwrap();
    let answered = started.elapsed();
    let out = String::from_utf8_lossy(&out[..n]).into_owned();
    assert!(out.contains("> The tests moved."), "{out}");
    assert!(hook.wait().unwrap().success());
    let ended = started.elapsed();
    // The wait for the server came after the answer.
    let waited = ended - answered;
    assert!(waited > Duration::from_secs(2), "{answered:?} {ended:?}");
    assert!(ended < Duration::from_secs(5), "{ended:?}");
}
