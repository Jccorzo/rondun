//! One connection of the desktop app while an answer waits for a file that doesn't open (a disk
//! that doesn't answer, a system that asks the person first): the other requests and the feed go
//! on, the same question isn't in work twice, and a long answer says that it goes on.

use api::Version;
use api::local::LocalRepository;
use api::routes::route;
use api::socket::{Hello, HelloAnswer, SocketAnswer, SocketEvent, SocketMessage, SocketRequest};
use local_core::config::SignIn;
use local_core::local::{ApiAnswer, ApiCall};
use local_core::local_routes::{LocalRoutes, MachineFacts};
use local_core::memory::MemoryLocal;
use local_core::net::{NetConfig, Server, http_client};
use local_core::socket::{Connection, serve};
use local_core::works::{Asked, FILES_AT_ONCE, Waits, Work, Works};
use rules::Millis;
use rules::session::Agent;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use testkit::server::{FakeServer, new_id};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf};

/// Long enough for a loaded machine, and short beside a wait that never ends.
const SOON: Duration = Duration::from_secs(20);

/// A machine some of whose answers stay at work until the test lets them go.
#[derive(Default)]
struct Slow {
    /// The paths whose answers stay.
    stuck: Mutex<HashSet<String>>,
    changed: Condvar,
    /// What began and what ended, in order.
    log: Mutex<Vec<String>>,
}

impl Slow {
    fn stick(&self, path: &str) {
        self.stuck.lock().unwrap().insert(path.to_owned());
    }

    fn let_go(&self, path: &str) {
        self.stuck.lock().unwrap().remove(path);
        self.changed.notify_all();
    }

    fn work(&self, path: &str) -> ApiAnswer {
        self.log.lock().unwrap().push(format!("begin {path}"));
        let stuck = self.stuck.lock().unwrap();
        drop(self.changed.wait_while(stuck, |s| s.contains(path)));
        self.log.lock().unwrap().push(format!("end {path}"));
        ApiAnswer {
            status: 200,
            body: json!({ "path": path }),
        }
    }

    fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }

    /// How often `path` was begun.
    fn begun(&self, path: &str) -> usize {
        let line = format!("begin {path}");
        self.log().iter().filter(|l| **l == line).count()
    }
}

/// Lets everything go at the end, also of a test that fails: a thread that waits would keep the
/// runtime from ending.
struct LetsGo(Arc<Slow>);

impl Drop for LetsGo {
    fn drop(&mut self) {
        if let Ok(mut stuck) = self.0.stuck.lock() {
            stuck.clear();
        }
        self.0.changed.notify_all();
    }
}

impl MachineFacts for Slow {
    fn repositories(&self) -> Result<Vec<LocalRepository>, String> {
        self.work(route("local_repositories").unwrap().path);
        Ok(Vec::new())
    }
    fn last_event_of(&self, _agent: Agent) -> Result<Option<Millis>, String> {
        Ok(None)
    }
    fn project_route(&self, call: &ApiCall<'_>) -> Option<ApiAnswer> {
        Some(self.work(call.path))
    }
    fn continue_with_server(&self, call: &ApiCall<'_>, _: &SignIn) -> Option<ApiAnswer> {
        Some(self.work(call.path))
    }
}

struct App {
    slow: Arc<Slow>,
    r: BufReader<ReadHalf<DuplexStream>>,
    w: Option<WriteHalf<DuplexStream>>,
    events: tokio::sync::broadcast::Sender<SocketEvent>,
    _lets_go: LetsGo,
}

/// Longer than a test waits for anything: for what is about the order of things, on a loaded
/// machine too.
fn waits() -> Waits {
    Waits {
        answer: SOON * 3,
        working: SOON * 3,
    }
}

impl App {
    async fn open(waits: Waits, server: Option<Server>) -> App {
        let slow = Arc::new(Slow::default());
        let (events, heard) = tokio::sync::broadcast::channel(8);
        let (client, core_end) = tokio::io::duplex(1 << 20);
        tokio::spawn(serve(
            core_end,
            Connection {
                api: Arc::new(MemoryLocal::new(api::MachineId::new(new_id()))),
                server,
                source: None,
                events: heard,
                now: || testkit::NOW.into(),
                poke: None,
                routes: Some(Arc::new(LocalRoutes {
                    setup: Err("none here".into()),
                    facts: slow.clone(),
                    now: || testkit::NOW.into(),
                })),
                files: None,
                me: None,
                works: Arc::new(Works::with_waits(waits)),
            },
        ));
        let (read, w) = tokio::io::split(client);
        let mut app = App {
            _lets_go: LetsGo(slow.clone()),
            slow,
            r: BufReader::new(read),
            w: Some(w),
            events,
        };
        app.send(&Hello {
            client_version: Version::this(),
            client: "app".into(),
        })
        .await;
        let hello: HelloAnswer = serde_json::from_str(&app.line().await).unwrap();
        assert!(hello.compatible);
        app
    }

    async fn send(&mut self, v: &impl serde::Serialize) {
        let mut b = serde_json::to_vec(v).unwrap();
        b.push(b'\n');
        self.w.as_mut().unwrap().write_all(&b).await.unwrap();
    }

    /// Asks `name` with the path's `values`; returns the path.
    async fn ask(&mut self, id: u64, name: &str, values: &[&str]) -> String {
        let route = route(name).unwrap();
        let path = api::routes::fill(route.path, values);
        self.send(&SocketRequest {
            id,
            method: route.method,
            path: path.clone(),
            body: (route.method != api::routes::Method::Get).then(|| json!({})),
        })
        .await;
        path
    }

    async fn line(&mut self) -> String {
        let mut s = String::new();
        let read = tokio::time::timeout(SOON, self.r.read_line(&mut s)).await;
        assert!(read.expect("the core says something").unwrap() > 0, "open");
        s
    }

    async fn message(&mut self) -> SocketMessage {
        serde_json::from_str(&self.line().await).unwrap()
    }

    /// The statuses of the next `many` answers, by the ids of their questions.
    async fn statuses(&mut self, many: usize) -> std::collections::BTreeMap<u64, u16> {
        let mut all = std::collections::BTreeMap::new();
        for _ in 0..many {
            let a = self.answer().await;
            all.insert(a.id, a.status);
        }
        all
    }

    async fn answer(&mut self) -> SocketAnswer {
        match self.message().await {
            SocketMessage::Answer(a) => a,
            other => panic!("an answer, not {other:?}"),
        }
    }

    /// Waits until the core works on `path` for the `times`th time.
    async fn at_work(&self, path: &str, times: usize) {
        let begun = async {
            while self.slow.begun(path) < times {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let begun = tokio::time::timeout(SOON, begun).await;
        assert!(begun.is_ok(), "{path} begins: {:?}", self.slow.log());
    }
}

fn an_event() -> SocketEvent {
    SocketEvent {
        repository: api::RepositoryId::new("r1"),
        event: api::feed::FeedEvent {
            seq: 1,
            kind: api::feed::FeedKind::Claim.into(),
            entity: "c1".into(),
            at: testkit::NOW,
        },
    }
}

fn code(a: &SocketAnswer) -> (u16, &str) {
    let code = a.body["error"]["code"].as_str().unwrap_or_default();
    (a.status, code)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stuck_answer_holds_up_no_other_and_not_the_feed() {
    let mut app = App::open(waits(), None).await;
    app.slow.stick("/v0/local/repositories");
    let stuck = app.ask(1, "local_repositories", &[]).await;
    app.at_work(&stuck, 1).await;

    app.ask(2, "local_projects", &[]).await;
    assert_eq!((app.answer().await.id, 200), (2, 200));
    app.events.send(an_event()).unwrap();
    assert!(matches!(app.message().await, SocketMessage::Event(_)));
    app.ask(3, "local_project_sync", &["p1"]).await;
    assert_eq!(app.answer().await.id, 3, "a write goes on too");

    app.slow.let_go(&stuck);
    let late = app.answer().await;
    assert_eq!((late.id, late.status), (1, 200), "it comes when it can");
}

/// The app asks for a list again and again. While the first one is stuck, no other begins: each
/// would keep a thread, a place and a connection to the store.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_question_that_is_stuck_is_in_work_once() {
    let short = Waits {
        answer: Duration::from_millis(300),
        ..waits()
    };
    let mut app = App::open(short, None).await;
    app.slow.stick("/v0/local/projects");
    for id in 1..=5 {
        let path = app.ask(id, "local_projects", &[]).await;
        app.at_work(&path, 1).await;
        let late = app.answer().await;
        assert_eq!(late.id, id);
        assert_eq!(code(&late), (503, "unavailable"));
    }
    assert_eq!(app.slow.begun("/v0/local/projects"), 1);

    // It opens: the next one is answered.
    app.slow.let_go("/v0/local/projects");
    let mut id = 6;
    loop {
        app.ask(id, "local_projects", &[]).await;
        if app.answer().await.status == 200 {
            break;
        }
        id += 1;
        assert!(id < 100, "the work ends");
    }
    assert_eq!(app.slow.begun("/v0/local/projects"), 2);
}

/// The app asks for more lists at once than read files at the same time: the others wait for a
/// place. Nothing is stuck, so all of them are answered.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn more_questions_than_places_are_all_answered() {
    let mut app = App::open(waits(), None).await;
    let many = FILES_AT_ONCE * 3;
    for n in 0..many {
        let path = app
            .ask(n as u64, "local_project_files", &[&format!("p{n}")])
            .await;
        if n < FILES_AT_ONCE {
            app.slow.stick(&path);
        }
    }
    // Most of the first ones are at work and stay a moment.
    tokio::time::sleep(Duration::from_millis(200)).await;
    for n in 0..FILES_AT_ONCE {
        app.slow.let_go(&format!("/v0/local/projects/p{n}/files"));
    }
    let statuses = app.statuses(many).await;
    assert_eq!(statuses.len(), many);
    assert!(statuses.values().all(|s| *s == 200), "{statuses:?}");
}

/// Every place for answers that read files is taken by one that is stuck. What reads none is
/// answered all the same: the store's own facts, and what the team server knows.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stuck_answers_leave_room_for_what_reads_no_file() {
    let fake = FakeServer::start().await;
    let ana = fake.add_person("Ana");
    let machine = api::MachineId::new(new_id());
    let token = fake.add_machine(&ana, &machine, "mac");
    let http = http_client(&NetConfig::default()).unwrap();
    let server = Server::new(http, &fake.url, Some(token));
    let mut app = App::open(waits(), Some(server)).await;
    let mut stuck = Vec::new();
    for n in 0..FILES_AT_ONCE {
        let project = format!("p{n}");
        app.slow
            .stick(&format!("/v0/local/projects/{project}/files"));
        let path = app.ask(n as u64, "local_project_files", &[&project]).await;
        app.at_work(&path, 1).await;
        stuck.push(path);
    }
    let waiting = app.ask(100, "local_project_files", &["more"]).await;

    app.ask(101, "local_settings", &[]).await;
    assert_eq!((app.answer().await.id, 200), (101, 200));
    app.ask(102, "me", &[]).await;
    let me = app.answer().await;
    assert_eq!((me.id, me.status), (102, 200), "{}", me.body);

    // One place is free again, and the one that waited gets it.
    assert_eq!(app.slow.begun(&waiting), 0);
    app.slow.let_go(&stuck[0]);
    let done = app.statuses(2).await;
    assert_eq!(done, [(0, 200), (100, 200)].into());
}

/// When no place gets free in time, the question is late as any other.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_question_without_a_place_is_late() {
    let short = Waits {
        answer: Duration::from_millis(1500),
        ..waits()
    };
    let mut app = App::open(short, None).await;
    for n in 0..FILES_AT_ONCE {
        let project = format!("p{n}");
        app.slow
            .stick(&format!("/v0/local/projects/{project}/files"));
        app.ask(n as u64, "local_project_files", &[&project]).await;
    }
    let late = app.statuses(FILES_AT_ONCE).await;
    assert!(late.values().all(|s| *s == 503), "{late:?}");
    let more = app.ask(100, "local_project_files", &["more"]).await;
    let late = app.answer().await;
    assert_eq!((late.id, code(&late)), (100, (503, "unavailable")));
    assert_eq!(app.slow.begun(&more), 0);
}

/// A team server that takes requests and answers none until it is told to hang up.
struct Silent {
    url: String,
    asked: Arc<Mutex<Vec<String>>>,
    hang_up: tokio::sync::mpsc::Sender<()>,
}

impl Silent {
    async fn start() -> Silent {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let asked: Arc<Mutex<Vec<String>>> = Arc::default();
        let (hang_up, mut told) = tokio::sync::mpsc::channel::<()>(1);
        let log = asked.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let mut request = BufReader::new(stream);
                let mut first = String::new();
                request.read_line(&mut first).await.unwrap();
                log.lock().unwrap().push(first.trim_end().to_owned());
                if told.recv().await.is_none() {
                    return;
                }
            }
        });
        Silent {
            url,
            asked,
            hang_up,
        }
    }

    async fn heard(&self, many: usize) -> Vec<String> {
        let heard = async {
            while self.asked.lock().unwrap().len() < many {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let _ = tokio::time::timeout(SOON, heard).await;
        self.asked.lock().unwrap().clone()
    }
}

/// The team server takes a write and doesn't answer. The app hears that it goes on, and its writes
/// on this machine are done. A second write for the server keeps its place behind the first.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_write_the_server_does_not_answer_holds_up_no_write_here() {
    let silent = Silent::start().await;
    let http = http_client(&NetConfig::default()).unwrap();
    let server = Server::new(http, &silent.url, Some("t".into()));
    let quick = Waits {
        working: Duration::from_millis(200),
        ..waits()
    };
    let mut app = App::open(quick, Some(server)).await;
    let first = app.ask(1, "invitation_create", &["t1"]).await;
    assert_eq!(app.message().await, SocketMessage::Working { id: 1 });
    app.ask(2, "local_project_sync", &["p"]).await;
    assert_eq!(app.answer().await.id, 2);
    let second = app.ask(3, "invitation_create", &["t2"]).await;
    assert_eq!(app.message().await, SocketMessage::Working { id: 3 });
    app.ask(4, "local_project_sync", &["p"]).await;
    assert_eq!(app.answer().await.id, 4);
    let asked = silent.heard(1).await;
    assert!(asked.len() == 1 && asked[0].contains(&first), "{asked:?}");

    silent.hang_up.send(()).await.unwrap();
    let gave_up = app.answer().await;
    assert_eq!((gave_up.id, gave_up.status), (1, 503));
    let asked = silent.heard(2).await;
    assert!(asked.len() == 2 && asked[1].contains(&second), "{asked:?}");
    silent.hang_up.send(()).await.unwrap();
    assert_eq!(app.answer().await.id, 3);

    // An open page of a plan asks the server again and again. That is no write.
    app.ask(5, "plan_poll", &["t1", "p1"]).await;
    assert_eq!(silent.heard(3).await.len(), 3);
    app.ask(6, "local_project_sync", &["p"]).await;
    assert_eq!(app.answer().await.id, 6);
    silent.hang_up.send(()).await.unwrap();
    assert_eq!(app.answer().await.id, 5);
}

/// The person closes the window that looks for repositories and opens it again while the system
/// asks them about a folder: the second search waits for the first, however long that takes. A
/// write asked twice is a second one, and who asked for it hears at once that the first goes on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_search_for_repositories_waits_for_the_first() {
    let works = Arc::new(Works::with_waits(Waits {
        working: Duration::from_millis(50),
        ..waits()
    }));
    for (name, second_waits) in [
        ("local_repositories_scan", true),
        ("local_project_sync", false),
    ] {
        let route = route(name).unwrap();
        let path = api::routes::fill(route.path, &["p"][..route.path.matches('{').count()]);
        let (let_go, stays) = std::sync::mpsc::channel::<()>();
        let run = |answer: Box<dyn FnOnce() -> u8 + Send>| {
            let (works, asked) = (works.clone(), Asked::new(route.method, &path, None));
            tokio::spawn(async move {
                let began = Instant::now();
                works.run(Work::Files, asked, began, answer).await
            })
        };
        let first = run(Box::new(move || {
            let _ = stays.recv();
            1
        }));
        tokio::time::sleep(Duration::from_millis(200)).await;
        let second = run(Box::new(|| 2));
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(second.is_finished(), !second_waits, "{name}");
        let_go.send(()).unwrap();
        assert_eq!(first.await.unwrap(), Ok(1), "{name}");
        assert_eq!(second.await.unwrap().is_ok(), second_waits, "{name}");
    }
}

/// The app doesn't wait for the answer to one write before it asks for the next: they are done in
/// that order, and a read asked for after them sees what they did.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn writes_are_done_in_the_order_they_were_asked_for() {
    let mut app = App::open(waits(), None).await;
    app.slow.stick("/v0/local/projects/a/sync");
    let a = app.ask(1, "local_project_sync", &["a"]).await;
    let b = app.ask(2, "local_project_sync", &["b"]).await;
    app.at_work(&a, 1).await;
    // A read waits a moment for them, and no longer.
    let read = app.ask(3, "local_projects", &[]).await;
    app.at_work(&read, 1).await;
    assert_eq!(app.answer().await.id, 3);
    assert_eq!(
        app.slow.begun(&b),
        0,
        "the second write waits for the first"
    );

    app.slow.let_go(&a);
    assert_eq!(app.answer().await.id, 1);
    let read = app.ask(4, "local_projects", &[]).await;
    assert_eq!(app.answer().await.id, 2);
    assert_eq!(app.answer().await.id, 4);
    let log = app.slow.log();
    let at = |line: String| log.iter().rposition(|l| *l == line).unwrap();
    assert!(at(format!("end {a}")) < at(format!("begin {b}")), "{log:?}");
    assert!(
        at(format!("end {b}")) < at(format!("begin {read}")),
        "{log:?}"
    );
}

/// A write of files can take long. The app hears that it goes on, its next write isn't held up,
/// and the answer still comes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_long_answer_says_that_it_goes_on() {
    let quick = Waits {
        working: Duration::from_millis(200),
        ..waits()
    };
    let mut app = App::open(quick, None).await;
    for (id, name, values) in [
        (1, "local_project_file_put", &["p"][..]),
        (2, "local_project_file_resolve", &["p", "f"][..]),
        (3, "local_session_pause_and_save", &["s"][..]),
        (4, "local_project_delete", &["p"][..]),
    ] {
        let path = api::routes::fill(route(name).unwrap().path, values);
        app.slow.stick(&path);
        app.ask(id, name, values).await;
        assert_eq!(app.message().await, SocketMessage::Working { id }, "{name}");
        app.ask(id + 10, "local_project_sync", &["other"]).await;
        assert_eq!(app.answer().await.id, id + 10);
        // The same again doesn't begin a second time.
        app.ask(id + 20, name, values).await;
        let again = app.answer().await;
        assert_eq!((again.id, code(&again)), (id + 20, (503, "unavailable")));
        assert_eq!(app.slow.begun(&path), 1);

        app.slow.let_go(&path);
        let done = app.answer().await;
        assert_eq!((done.id, done.status), (id, 200), "{name}");
    }
}

/// A client that has asked all it wants closes its side and still listens.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_that_asks_nothing_more_still_hears_its_answers() {
    let mut app = App::open(waits(), None).await;
    app.slow.stick("/v0/local/projects");
    let path = app.ask(1, "local_projects", &[]).await;
    app.at_work(&path, 1).await;
    app.w.take().unwrap().shutdown().await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    app.slow.let_go(&path);
    assert_eq!(app.answer().await.id, 1);
}

/// Half a request has come when something happens in the feed: the other half still belongs to it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_in_two_parts_survives_an_event_between_them() {
    let mut app = App::open(waits(), None).await;
    let line = serde_json::to_string(&SocketRequest {
        id: 1,
        method: api::routes::Method::Get,
        path: "/v0/local/projects".into(),
        body: None::<Value>,
    })
    .unwrap();
    let (first, second) = line.split_at(line.len() / 2);
    let w = app.w.as_mut().unwrap();
    w.write_all(first.as_bytes()).await.unwrap();
    // The core has read what there is.
    tokio::time::sleep(Duration::from_millis(100)).await;
    app.events.send(an_event()).unwrap();
    assert!(matches!(app.message().await, SocketMessage::Event(_)));
    let w = app.w.as_mut().unwrap();
    w.write_all(second.as_bytes()).await.unwrap();
    w.write_all(b"\n").await.unwrap();
    assert_eq!(app.answer().await.id, 1);
}
