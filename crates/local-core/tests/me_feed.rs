//! The person's live feed, as the core holds it for the desktop app: the stream is opened only
//! while an app is connected, each `team` event reaches the app as `me_team` at once, a stream
//! the server ends is opened again, a server without the feed is asked again later and says
//! nothing to the app, and a refused sign-in stops the stream until another one.

use api::socket::{Hello, HelloAnswer, SocketMessage, SocketRequest};
use api::{MachineId, TeamId, Version};
use local_core::memory::MemoryLocal;
use local_core::net::{NetConfig, Server, http_client};
use local_core::run::Core;
use local_core::socket::{Connection, serve};
use rules::people::Role;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use testkit::server::{FakeServer, new_id};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, ReadHalf, WriteHalf};

type Local = MemoryLocal;

/// A core whose stored sign-in is `token` (changed by the test), with its feed loop running.
struct Machine {
    core: Arc<Core<Local>>,
    token: Arc<Mutex<Option<String>>>,
    _stop: tokio::sync::oneshot::Sender<()>,
}

fn machine(fake: &FakeServer, token: Option<String>) -> Machine {
    let http = http_client(&NetConfig::default()).unwrap();
    let url = fake.url.clone();
    let token = Arc::new(Mutex::new(token));
    let read = token.clone();
    let find = Box::new(move || {
        let t = read.lock().unwrap().clone();
        Ok(t.map(|t| Server::new(http.clone(), &url, Some(t))))
    });
    let local = Arc::new(MemoryLocal::new(MachineId::new(new_id())));
    let core = Core::new(local, find, || testkit::NOW.into());
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(core.clone().me_feed_loop(async {
        let _ = stopped.await;
    }));
    Machine {
        core,
        token,
        _stop: stop,
    }
}

/// The app's end of the core's socket.
struct App {
    r: BufReader<ReadHalf<tokio::io::DuplexStream>>,
    w: WriteHalf<tokio::io::DuplexStream>,
    next_id: u64,
    /// The feed's messages heard so far, in order.
    heard: Vec<SocketMessage>,
    /// Keeps the repositories' events open, so the connection stays.
    _events: tokio::sync::broadcast::Sender<api::socket::SocketEvent>,
}

async fn connect(m: &Machine, client: &str) -> App {
    let (events_tx, events) = tokio::sync::broadcast::channel(4);
    let (app_end, core_end) = tokio::io::duplex(1 << 16);
    tokio::spawn(serve(
        core_end,
        Connection {
            api: m.core.local.clone(),
            server: None,
            source: Some(m.core.clone()),
            events,
            now: || testkit::NOW.into(),
            poke: None,
            routes: None,
            files: None,
            me: Some(m.core.me_feed.clone()),
            works: Default::default(),
        },
    ));
    let (read, mut w) = tokio::io::split(app_end);
    let mut r = BufReader::new(read);
    write(
        &mut w,
        &Hello {
            client_version: Version::this(),
            client: client.into(),
        },
    )
    .await;
    let mut s = String::new();
    r.read_line(&mut s).await.unwrap();
    let hello: HelloAnswer = serde_json::from_str(&s).unwrap();
    assert!(hello.compatible);
    App {
        r,
        w,
        next_id: 1,
        heard: Vec::new(),
        _events: events_tx,
    }
}

async fn write(w: &mut (impl AsyncWriteExt + Unpin), v: &impl serde::Serialize) {
    let mut b = serde_json::to_vec(v).unwrap();
    b.push(b'\n');
    w.write_all(&b).await.unwrap();
}

impl App {
    /// The next message within `wait`, or `None`.
    async fn message(&mut self, wait: Duration) -> Option<SocketMessage> {
        let mut s = String::new();
        match tokio::time::timeout(wait, self.r.read_line(&mut s)).await {
            Ok(Ok(n)) if n > 0 => Some(serde_json::from_str(&s).unwrap()),
            _ => None,
        }
    }

    /// Waits up to `wait` for a feed message `want` says it is; every feed message is kept.
    async fn hear(&mut self, wait: Duration, want: impl Fn(&SocketMessage) -> bool) -> bool {
        let until = tokio::time::Instant::now() + wait;
        loop {
            let left = until.saturating_duration_since(tokio::time::Instant::now());
            let Some(m) = self.message(left).await else {
                return false;
            };
            if matches!(m, SocketMessage::Answer(_)) {
                continue;
            }
            let hit = want(&m);
            self.heard.push(m);
            if hit {
                return true;
            }
        }
    }

    /// One request; feed messages that come before its answer are kept.
    async fn ask(&mut self, route: &str, values: &[&str], body: Option<Value>) -> (u16, Value) {
        let r = api::routes::route(route).expect("a route");
        let id = self.next_id;
        self.next_id += 1;
        write(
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
            let m = self
                .message(Duration::from_secs(10))
                .await
                .expect("an answer");
            match m {
                SocketMessage::Answer(a) if a.id == id => return (a.status, a.body),
                SocketMessage::Answer(_) => {}
                other => self.heard.push(other),
            }
        }
    }
}

const SOON: Duration = Duration::from_secs(5);

fn team_event(team: &TeamId) -> impl Fn(&SocketMessage) -> bool + '_ {
    move |m| matches!(m, SocketMessage::MeTeam(e) if &e.team == team)
}

async fn eventually(what: &str, check: impl Fn() -> bool) {
    for _ in 0..100 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{what}");
}

#[tokio::test]
async fn an_invitation_opened_and_accepted_reaches_the_app_at_once() {
    let fake = FakeServer::start().await;
    let ana = fake.add_person("Ana");
    let bob = fake.add_person("Bob");
    let team = fake.add_team(&ana);
    let token = fake.add_machine(&ana, &MachineId::new(new_id()), "mac");
    let m = machine(&fake, Some(token));
    let mut app = connect(&m, "desktop").await;
    assert!(app.hear(SOON, |m| *m == SocketMessage::MeReady).await);

    let id = new_id();
    let (status, body) = app
        .ask(
            "invitation_create",
            &[team.as_str()],
            Some(json!({"id": id, "role": "member", "email": "bob@example.com"})),
        )
        .await;
    assert_eq!(status, 201, "{body}");
    // Before the answer or after it: neither waits for the other.
    let made = app.heard.iter().any(team_event(&team));
    assert!(made || app.hear(SOON, team_event(&team)).await, "made");

    app.heard.clear();
    fake.open_invitation(&api::InvitationId::new(&id));
    assert!(app.hear(SOON, team_event(&team)).await, "opened");
    let (_, members) = app.ask("members", &[team.as_str()], None).await;
    assert!(
        members["invitations"][0]["opened_at"].is_number(),
        "{members}"
    );

    fake.accept_invitation(&api::InvitationId::new(&id), &bob);
    assert!(app.hear(SOON, team_event(&team)).await, "accepted");
    // Accepted, it leaves the list at once, and Bob is in the team.
    let (_, members) = app.ask("members", &[team.as_str()], None).await;
    assert_eq!(members["invitations"], json!([]), "{members}");
    assert!(
        members["members"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["person"]["name"] == "Bob"),
        "{members}"
    );

    // Someone removed from a team: everyone left in it hears it.
    fake.add_member(&team, &bob, Role::Member);
    app.heard.clear();
    fake.remove_member(&team, &bob);
    assert!(app.hear(SOON, team_event(&team)).await, "removed");
    // One stream the whole time, with the machine token, as the app.
    assert_eq!(fake.count("me_feed"), 1);
    assert_eq!(fake.surfaces("me_feed"), [Some("app".to_owned())]);
}

#[tokio::test]
async fn the_stream_is_open_only_while_an_app_is_connected() {
    let fake = FakeServer::start().await;
    let ana = fake.add_person("Ana");
    fake.add_team(&ana);
    let token = fake.add_machine(&ana, &MachineId::new(new_id()), "mac");
    let m = machine(&fake, Some(token));
    // The IDE's panel and the command don't hold it open.
    let mut ide = connect(&m, "ide").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(fake.count("me_feed"), 0);
    assert_eq!(ide.message(Duration::from_millis(100)).await, None);

    let mut app = connect(&m, "desktop").await;
    assert!(app.hear(SOON, |m| *m == SocketMessage::MeReady).await);
    assert_eq!(fake.count("me_feed"), 1);
    // A second app hears that the stream is live as it connects; no second stream.
    let mut second = connect(&m, "desktop").await;
    assert!(second.hear(SOON, |m| *m == SocketMessage::MeReady).await);
    assert_eq!(fake.count("me_feed"), 1);

    drop(app);
    drop(second);
    eventually("the stream closed once no app is connected", || {
        fake.me_feeds() == 0
    })
    .await;
    assert_eq!(fake.count("me_feed"), 1);
}

#[tokio::test]
async fn a_stream_the_server_ends_is_opened_again_at_once() {
    let fake = FakeServer::start().await;
    let ana = fake.add_person("Ana");
    let team = fake.add_team(&ana);
    let token = fake.add_machine(&ana, &MachineId::new(new_id()), "mac");
    let m = machine(&fake, Some(token));
    let mut app = connect(&m, "desktop").await;
    assert!(app.hear(SOON, |m| *m == SocketMessage::MeReady).await);

    fake.end_me_feeds();
    assert!(app.hear(SOON, |m| *m == SocketMessage::MeDown).await);
    assert!(
        app.hear(Duration::from_millis(900), |m| *m == SocketMessage::MeReady)
            .await,
        "opened again without waiting"
    );
    assert_eq!(fake.count("me_feed"), 2);
    fake.wake_team(&team);
    assert!(app.hear(SOON, team_event(&team)).await);
}

#[tokio::test]
async fn a_server_without_the_feed_is_asked_again_later_and_the_app_hears_nothing() {
    let fake = FakeServer::start().await;
    fake.serve_me_feed(false);
    let ana = fake.add_person("Ana");
    let team = fake.add_team(&ana);
    let token = fake.add_machine(&ana, &MachineId::new(new_id()), "mac");
    let m = machine(&fake, Some(token));
    let mut app = connect(&m, "desktop").await;

    // 404: asked again after 1 s, then 2 s; the app hears nothing and its reads go on.
    let (status, _) = app.ask("members", &[team.as_str()], None).await;
    assert_eq!(status, 200);
    assert!(
        !app.hear(Duration::from_millis(2_500), |_| true).await,
        "{:?}",
        app.heard
    );
    assert_eq!(fake.count("me_feed"), 2, "at once, then after a second");

    // The server is updated: the next try opens the stream.
    fake.serve_me_feed(true);
    assert!(app.hear(SOON, |m| *m == SocketMessage::MeReady).await);
    assert_eq!(fake.count("me_feed"), 3);
}

#[tokio::test]
async fn a_refused_sign_in_stops_the_stream_until_another_one() {
    let fake = FakeServer::start().await;
    let ana = fake.add_person("Ana");
    fake.add_team(&ana);
    let m = machine(&fake, Some("not-a-token".into()));
    let mut app = connect(&m, "desktop").await;

    // 401: no stream again with that token.
    assert!(!app.hear(Duration::from_millis(1_500), |_| true).await);
    assert_eq!(fake.count("me_feed"), 1);

    // Signed in again: the stream opens.
    let token = fake.add_machine(&ana, &MachineId::new(new_id()), "mac");
    *m.token.lock().unwrap() = Some(token);
    assert!(
        app.hear(Duration::from_secs(8), |m| *m == SocketMessage::MeReady)
            .await
    );
    assert_eq!(fake.count("me_feed"), 2);
}
