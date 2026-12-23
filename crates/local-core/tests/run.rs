//! The core's loops: a write through the socket is sent at once; with the server down the core
//! waits and says so; when it is back, a poke sends everything.

use api::requests::ClaimRequest;
use api::routes::Method;
use api::socket::{Hello, SocketMessage, SocketRequest};
use api::{MachineId, Version};
use local_core::config::SignIn;
use local_core::local::{Local, LocalApi};
use local_core::memory::MemoryLocal;
use local_core::net::{NetConfig, Server, http_client};
use local_core::run::{Accept, Core, Health};
use local_core::sync::Stop;
use rules::claim::ClaimStatus;
use std::sync::Arc;
use testkit::server::{FakeServer, new_id};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};
use tokio::sync::mpsc;

/// Hands out the core's ends of in-memory connections.
struct Pipes(mpsc::Receiver<DuplexStream>);

impl Accept for Pipes {
    type Stream = DuplexStream;
    async fn accept(&mut self) -> std::io::Result<DuplexStream> {
        self.0
            .recv()
            .await
            .ok_or_else(|| std::io::Error::other("closed"))
    }
}

/// Waits until `check` holds when a round ends, giving up after `rounds` more rounds. The core
/// sets its health once per round, when the round ends, and sends it to its receivers; this
/// waits on that event, so it never reads the state half way through a round and needs no
/// clock. Rounds keep coming on their own (every [`api::feed::POLL_EVERY_MS`] at most), so a
/// wait that fails ends.
async fn at_round_end<L: Local + LocalApi + 'static>(
    core: &Core<L>,
    rounds: u64,
    what: &str,
    mut check: impl FnMut(&Health) -> bool,
) {
    let mut ends = core.health.subscribe();
    let first = ends.borrow().rounds;
    loop {
        let health = ends.borrow_and_update().clone();
        if check(&health) {
            return;
        }
        assert!(
            health.rounds < first + rounds,
            "{what} didn't happen in {rounds} rounds: {health:?}"
        );
        ends.changed().await.expect("the core is running");
    }
}

/// Pokes the core and waits for the next round to end.
async fn poke_and_wait<L: Local + LocalApi + 'static>(core: &Core<L>) {
    let mut ends = core.health.subscribe();
    core.poke.notify_one();
    ends.changed().await.expect("the core is running");
}

fn now() -> rules::Millis {
    testkit::NOW.into()
}

#[tokio::test]
async fn a_write_through_the_socket_is_sent_at_once_and_the_core_waits_while_the_server_is_down() {
    let fake = FakeServer::start().await;
    let ana = fake.add_person("Ana");
    let team = fake.add_team(&ana);
    let machine = MachineId::new(new_id());
    let token = fake.add_machine(&ana, &machine, "mac");
    let local = Arc::new(MemoryLocal::new(machine));
    let repo = local.add_repository("github:1001", "shop");
    let issue = local.add_item(&repo, Some(42), "Fix the login page");
    local.start_join(&repo, &team, &[issue]).unwrap();
    let server = Server::new(
        http_client(&NetConfig::default()).unwrap(),
        &fake.url,
        Some(token),
    );
    let core = Core::new(
        local.clone(),
        Box::new(move || Ok(Some(server.clone()))),
        now,
    );

    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let (pipes_tx, pipes_rx) = mpsc::channel(4);
    let (serve_stop_tx, serve_stop_rx) = tokio::sync::oneshot::channel::<()>();
    let sync = tokio::spawn(core.clone().sync_loop(async {
        let _ = stop_rx.await;
    }));
    let serving = tokio::spawn(core.clone().serve_loop(Pipes(pipes_rx), async {
        let _ = serve_stop_rx.await;
    }));

    // The first round joins.
    at_round_end(&core, 2, "the join", |h| {
        h.stopped.is_none() && local.home(&repo) == rules::repository::Home::Team
    })
    .await;

    // The app claims #42 for a session through the socket.
    let (session, _) = local.start_session(&repo, now());
    let (client, core_end) = tokio::io::duplex(1 << 16);
    pipes_tx.send(core_end).await.unwrap();
    let (read, mut write) = tokio::io::split(client);
    let mut read = BufReader::new(read);
    let mut send = async |v: serde_json::Value| {
        let mut b = serde_json::to_vec(&v).unwrap();
        b.push(b'\n');
        write.write_all(&b).await.unwrap();
    };
    send(
        serde_json::to_value(Hello {
            client_version: Version::this(),
            client: "app".into(),
        })
        .unwrap(),
    )
    .await;
    let mut line = String::new();
    read.read_line(&mut line).await.unwrap();
    let team_repo = local.team_repository(&repo).unwrap();
    let item = local.item_by_ref(&repo, "#42").unwrap().unwrap();
    send(
        serde_json::to_value(SocketRequest {
            id: 1,
            method: Method::Put,
            path: format!(
                "/v0/teams/{team}/repositories/{team_repo}/claims/{}",
                new_id()
            ),
            body: Some(
                serde_json::to_value(ClaimRequest {
                    item,
                    session: session.clone(),
                })
                .unwrap(),
            ),
        })
        .unwrap(),
    )
    .await;
    line.clear();
    read.read_line(&mut line).await.unwrap();
    let SocketMessage::Answer(a) = serde_json::from_str(&line).unwrap() else {
        panic!("an answer")
    };
    assert_eq!(a.status, 202);

    // The poke sends it well before the next 5-second round.
    let shared = local
        .shared_id(&local.item_by_ref(&repo, "#42").unwrap().unwrap())
        .unwrap();
    at_round_end(&core, 3, "the claim reaching the team", |h| {
        h.stopped.is_none() && fake.holder(&shared) == Some((session.clone(), ClaimStatus::Live))
    })
    .await;

    // The server goes down: the core says so, and waits.
    fake.set_reachable(false);
    local.start_session(&repo, now());
    core.poke.notify_one();
    at_round_end(&core, 3, "the core noticing", |h| {
        matches!(h.stopped, Some(Stop::NoAnswer(_)))
    })
    .await;
    assert_eq!(local.pending_count(), 1);

    // Back: a poke sends at once, whatever the wait was.
    fake.set_reachable(true);
    core.poke.notify_one();
    // The row goes out before the round ends; the health is set when it ends.
    at_round_end(&core, 3, "the row going out and its round ending", |h| {
        h.stopped.is_none() && local.pending_count() == 0
    })
    .await;

    stop_tx.send(()).unwrap();
    serve_stop_tx.send(()).unwrap();
    sync.await.unwrap();
    serving.await.unwrap();
}

#[tokio::test]
async fn a_refused_token_is_not_sent_again_and_a_new_sign_in_is_picked_up() {
    let fake = FakeServer::start().await;
    let ana = fake.add_person("Ana");
    let team = fake.add_team(&ana);
    let machine = MachineId::new(new_id());
    let first = fake.add_machine(&ana, &machine, "mac");
    let local = Arc::new(MemoryLocal::new(machine.clone()));
    let repo = local.add_repository("github:1001", "shop");
    let issue = local.add_item(&repo, Some(42), "Fix the login page");
    local.start_join(&repo, &team, &[issue]).unwrap();

    // The secret store, as the core reads it.
    let token = Arc::new(std::sync::Mutex::new(None::<String>));
    let http = http_client(&NetConfig::default()).unwrap();
    let (url, read) = (fake.url.clone(), token.clone());
    let find: local_core::run::FindServer = Box::new(move || {
        let t = read.lock().unwrap().clone();
        Ok(t.map(|t| Server::new(http.clone(), &url, Some(t))))
    });
    let core = Core::new(local.clone(), find, now);
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let sync = tokio::spawn(core.clone().sync_loop(async {
        let _ = stop_rx.await;
    }));

    // Not signed in: nothing is sent.
    at_round_end(&core, 1, "the core saying it is signed out", |h| {
        matches!(h.stopped, Some(Stop::SignedOut))
    })
    .await;
    assert_eq!(fake.count("join"), 0);

    // Signed in: it joins.
    *token.lock().unwrap() = Some(first);
    core.poke.notify_one();
    // Until the round that joined ends, the health still says "signed out" from before, and
    // the wait for the 401 below would end at once.
    at_round_end(&core, 2, "the join", |h| {
        h.stopped.is_none() && local.home(&repo) == rules::repository::Home::Team
    })
    .await;

    // The machine is removed on the server: 401, and the core stops sending that token.
    fake.remove_machine(&machine);
    local.start_session(&repo, now());
    core.poke.notify_one();
    at_round_end(&core, 3, "the 401", |h| {
        matches!(h.stopped, Some(Stop::SignedOut))
    })
    .await;
    let asked = fake.count("batch") + fake.count("feed");
    for _ in 0..3 {
        poke_and_wait(&core).await;
    }
    assert_eq!(fake.count("batch") + fake.count("feed"), asked);

    // Signed in again, as a new machine token: the row goes out.
    let second = fake.add_machine(&ana, &MachineId::new(new_id()), "mac again");
    *token.lock().unwrap() = Some(second);
    core.poke.notify_one();
    at_round_end(&core, 3, "the row going out", |h| {
        h.stopped.is_none() && local.pending_count() == 0
    })
    .await;

    stop_tx.send(()).unwrap();
    sync.await.unwrap();
}

/// The system may ask the person before it gives rondun its sign-in (a keychain does, for a new
/// version): until then nobody knows whether this machine is signed in, and the core goes on.
#[test]
fn a_sign_in_that_is_not_given_yet_is_not_a_sign_out_and_stops_nothing() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let fake = runtime.block_on(FakeServer::start());
    let ana = fake.add_person("Ana");
    let team = fake.add_team(&ana);
    let machine = MachineId::new(new_id());
    let token = fake.add_machine(&ana, &machine, "mac");
    let local = Arc::new(MemoryLocal::new(machine));
    let repo = local.add_repository("github:1001", "shop");
    local.start_join(&repo, &team, &[]).unwrap();
    let server = Server::new(
        http_client(&NetConfig::default()).unwrap(),
        &fake.url,
        Some(token),
    );
    let (allow, asked) = std::sync::mpsc::channel::<()>();
    let asked = std::sync::Mutex::new(asked);
    let find: local_core::run::FindServer = Box::new(move || {
        // Until the person answers; later reads have the answer.
        let _ = asked.lock().unwrap().recv();
        Ok(Some(server.clone()))
    });
    let core = Core::new(local.clone(), find, now);
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let sync = runtime.spawn(core.clone().sync_loop(async {
        let _ = stop_rx.await;
    }));
    let soon = |check: &dyn Fn() -> bool| {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while std::time::Instant::now() < end && !check() {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        check()
    };
    // Rounds go on, and say why nothing is sent.
    let said = soon(&|| {
        core.poke.notify_one();
        let health = core.health.borrow();
        health.rounds >= 2 && matches!(health.stopped, Some(Stop::NoAnswer(_)))
    });
    let waits = matches!(core.sign_in(), SignIn::Waiting);
    // The person allows it.
    drop(allow);
    let joined = soon(&|| {
        core.poke.notify_one();
        local.home(&repo) == rules::repository::Home::Team
    });
    let _ = stop_tx.send(());
    let stopped = soon(&|| sync.is_finished());
    runtime.shutdown_timeout(std::time::Duration::from_secs(5));
    assert!(said, "rounds go on without the sign-in");
    assert!(waits, "it isn't a sign-out");
    assert!(joined, "it sends once the sign-in is given");
    assert!(stopped, "the loop stops when it is told to");
}

static SIGN_IN_CLOCK: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

fn sign_in_now() -> rules::Millis {
    rules::Millis(SIGN_IN_CLOCK.load(std::sync::atomic::Ordering::SeqCst))
}

/// The running core reads the stored sign-in again every minute and after a 401: a sign-in as
/// another person replaces the server in use, and a sign-out stops it and empties the list of
/// the person's teams kept on this machine. Before, it kept the first token until a restart.
#[test]
fn the_core_follows_a_sign_out_and_a_sign_in_as_another_person() {
    use local_core::run::SIGN_IN_READ_EVERY;
    use std::sync::atomic::Ordering;
    SIGN_IN_CLOCK.store(testkit::NOW.0, Ordering::SeqCst);
    let advance = |by: rules::Millis| {
        SIGN_IN_CLOCK.fetch_add(by.0, Ordering::SeqCst);
    };
    let store = store::Store::open_in_memory().unwrap();
    let local = Arc::new(local_core::stored::StoreLocal::new(store, sign_in_now));
    let teams = |local: &local_core::stored::StoreLocal| {
        local
            .with(|s, now| s.cached_teams(now))
            .unwrap()
            .into_iter()
            .map(|t| t.name)
            .collect::<Vec<_>>()
    };
    local
        .with(|s, now| {
            s.save_teams(
                &[store::TeamCacheRow {
                    id: "t1".into(),
                    name: "Acme".into(),
                    role: rules::people::Role::Owner,
                    is_personal: false,
                    updated_at: now,
                    cloud: None,
                }],
                now,
            )
        })
        .unwrap();
    let stored = Arc::new(std::sync::Mutex::new(Some("token-ana".to_owned())));
    let http = http_client(&NetConfig::default()).unwrap();
    let read = stored.clone();
    let find: local_core::run::FindServer = Box::new(move || {
        let t = read.lock().unwrap().clone();
        Ok(t.map(|t| Server::new(http.clone(), "https://sync.example.com", Some(t))))
    });
    let core = Core::new(local.clone(), find, sign_in_now);
    let token = |core: &Core<local_core::stored::StoreLocal>| {
        core.server().and_then(|s| s.token().map(str::to_owned))
    };
    assert_eq!(token(&core).as_deref(), Some("token-ana"));
    assert_eq!(
        teams(&local),
        ["Acme"],
        "the first read keeps the person's teams"
    );

    // Bob signs in on this machine: seen within a minute, not before.
    *stored.lock().unwrap() = Some("token-bob".into());
    advance(rules::Millis::SECOND);
    assert_eq!(token(&core).as_deref(), Some("token-ana"));
    advance(SIGN_IN_READ_EVERY);
    assert_eq!(token(&core).as_deref(), Some("token-bob"));
    assert!(teams(&local).is_empty(), "Ana's teams are not Bob's");

    // A 401 makes the next ask read again, without waiting.
    local
        .with(|s, now| {
            s.save_teams(
                &[store::TeamCacheRow {
                    id: "t2".into(),
                    name: "Bob's team".into(),
                    role: rules::people::Role::Owner,
                    is_personal: false,
                    updated_at: now,
                    cloud: None,
                }],
                now,
            )
        })
        .unwrap();
    *stored.lock().unwrap() = None;
    core.told_signed_out();
    assert_eq!(token(&core), None, "signed out");
    assert!(teams(&local).is_empty(), "a sign-out empties the teams");
}

static STATES_CLOCK: std::sync::atomic::AtomicI64 =
    std::sync::atomic::AtomicI64::new(testkit::NOW.0);

fn states_now() -> rules::Millis {
    rules::Millis(STATES_CLOCK.load(std::sync::atomic::Ordering::SeqCst))
}

/// What one read of the stored sign-in does in [`SignIns`].
#[derive(Clone, Copy)]
enum Read {
    /// Takes the token as it is at the read's start.
    Token,
    /// The same, given back only once [`SignIns::go_on`] is called.
    Waits,
    Panics,
    Refused,
    /// No sign-in is stored.
    Nothing,
}

/// A core whose stored sign-in is read as a test says, with one team kept for its person.
struct SignIns {
    core: Arc<Core<local_core::stored::StoreLocal>>,
    token: Arc<std::sync::Mutex<String>>,
    next: Arc<std::sync::Mutex<Read>>,
    reads: Arc<std::sync::atomic::AtomicUsize>,
    go_on: std::sync::mpsc::Sender<()>,
}

impl SignIns {
    fn new(first: Read) -> SignIns {
        SignIns::with("https://sync.example.com".into(), first)
    }

    /// The same, signed in to the server at `url`.
    fn with(url: String, first: Read) -> SignIns {
        use std::sync::atomic::Ordering;
        let store = store::Store::open_in_memory().unwrap();
        let local = Arc::new(local_core::stored::StoreLocal::new(store, states_now));
        let team = store::TeamCacheRow {
            id: "t1".into(),
            name: "Acme".into(),
            role: rules::people::Role::Owner,
            is_personal: false,
            updated_at: states_now(),
            cloud: None,
        };
        local.with(|s, now| s.save_teams(&[team], now)).unwrap();
        let token = Arc::new(std::sync::Mutex::new("token-ana".to_owned()));
        let next = Arc::new(std::sync::Mutex::new(first));
        let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (go_on, wait) = std::sync::mpsc::channel::<()>();
        let wait = std::sync::Mutex::new(wait);
        let http = http_client(&NetConfig::default()).unwrap();
        let (stored, how, count) = (token.clone(), next.clone(), reads.clone());
        let find: local_core::run::FindServer = Box::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
            let how = *how.lock().unwrap();
            let token = stored.lock().unwrap().clone();
            match how {
                Read::Token => {}
                Read::Waits => {
                    let _ = wait.lock().unwrap().recv();
                }
                Read::Panics => panic!("a read that fails for the test"),
                Read::Refused => {
                    return Err(local_core::config::NotRead::Refused("Deny".into()));
                }
                Read::Nothing => return Ok(None),
            }
            Ok(Some(Server::new(http.clone(), &url, Some(token))))
        });
        SignIns {
            core: Core::new(local, find, states_now),
            token,
            next,
            reads,
            go_on,
        }
    }

    fn token(&self) -> Option<String> {
        self.core
            .server()
            .and_then(|s| s.token().map(str::to_owned))
    }

    fn reads(&self) -> usize {
        self.reads.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn read_as(&self, how: Read) {
        *self.next.lock().unwrap() = how;
    }

    fn teams(&self) -> usize {
        let teams = self.core.local.with(|s, now| s.cached_teams(now));
        teams.unwrap().len()
    }
}

fn later(by: rules::Millis) {
    STATES_CLOCK.fetch_add(by.0, std::sync::atomic::Ordering::SeqCst);
}

/// A read waits (the system asks the person), the server refuses the token, and the person signs
/// in again: the waiting read's answer is from before, so it is thrown away.
#[test]
fn a_read_from_before_a_new_sign_in_does_not_bring_the_old_one_back() {
    let s = SignIns::new(Read::Token);
    assert_eq!(s.token().as_deref(), Some("token-ana"));
    later(local_core::run::SIGN_IN_READ_EVERY);
    s.read_as(Read::Waits);
    assert_eq!(s.token().as_deref(), Some("token-ana"), "still in use");
    assert_eq!(s.reads(), 2);
    s.core.told_signed_out();
    s.read_as(Read::Token);
    *s.token.lock().unwrap() = "token-new".into();
    assert_eq!(
        s.token().as_deref(),
        Some("token-ana"),
        "one read at a time"
    );
    assert_eq!(s.reads(), 2);
    s.go_on.send(()).unwrap();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while s.reads() < 3 && std::time::Instant::now() < end {
        std::thread::sleep(std::time::Duration::from_millis(10));
        s.token();
    }
    assert_eq!(s.token().as_deref(), Some("token-new"));
    assert_eq!(s.reads(), 3);
}

/// The answer of a read is as old as its start: one that waited longer than a minute is followed
/// by another at the next ask.
#[test]
fn an_answer_is_as_old_as_the_start_of_its_read() {
    let s = SignIns::new(Read::Waits);
    assert_eq!(s.token(), None);
    assert!(matches!(s.core.sign_in(), SignIn::Waiting));
    // The live feed looks again while nobody is signed in: that starts no second question.
    s.core.told_signed_out();
    *s.token.lock().unwrap() = "token-new".into();
    later(local_core::run::SIGN_IN_READ_EVERY);
    s.read_as(Read::Token);
    s.go_on.send(()).unwrap();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while s.token().as_deref() != Some("token-new") && std::time::Instant::now() < end {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(s.token().as_deref(), Some("token-new"));
    assert_eq!(s.reads(), 2);
}

/// A read that ends without an answer says nothing about the sign-in.
#[test]
fn a_read_without_an_answer_is_not_a_sign_out() {
    let s = SignIns::new(Read::Token);
    assert_eq!(s.token().as_deref(), Some("token-ana"));
    s.read_as(Read::Panics);
    later(local_core::run::SIGN_IN_READ_EVERY);
    assert_eq!(s.token().as_deref(), Some("token-ana"));
    assert_eq!(s.reads(), 2);
    assert_eq!(s.teams(), 1, "the person's teams are kept");
}

/// The person chooses Deny: rondun goes on as before, and doesn't put the question to them at
/// every ask.
#[test]
fn a_refused_sign_in_is_not_a_sign_out_and_is_not_asked_for_at_once() {
    let s = SignIns::new(Read::Refused);
    assert_eq!(s.token(), None);
    let said = s.core.sign_in();
    assert!(
        matches!(said, SignIn::Unreadable(_)),
        "nobody knows, so not signed out: {said:?}"
    );
    for _ in 0..3 {
        s.core.told_signed_out();
        assert_eq!(s.token(), None);
    }
    assert_eq!(s.reads(), 1, "asked once");
    assert_eq!(s.teams(), 1, "the person's teams are kept");
    s.read_as(Read::Token);
    later(local_core::run::SIGN_IN_ASK_AGAIN);
    assert_eq!(s.token().as_deref(), Some("token-ana"));
    assert!(matches!(s.core.sign_in(), SignIn::In(_)));
}

/// The folders of one test, where another process marks a sign-in; removed with it.
struct Marked {
    root: std::path::PathBuf,
    folders: platform::Folders,
}

impl Marked {
    fn for_core(s: &SignIns) -> Marked {
        let root = std::env::temp_dir().join(format!("rondun-mark-{}", store::new_id()));
        let vars = platform::Vars {
            home: Some(root.join("home")),
            rondun_home: Some(root.join("rondun-home")),
            user_id: Some("test".into()),
            ..Default::default()
        };
        let folders = platform::Folders::resolve(platform::Os::current(), &vars).unwrap();
        folders.create().unwrap();
        let mark = local_core::config::sign_in_mark(&folders);
        s.core.sign_in_mark.set(mark).unwrap();
        Marked { root, folders }
    }

    fn change(&self) {
        local_core::config::mark_sign_in_change(&self.folders);
    }
}

impl Drop for Marked {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// After Deny, the person signs in with `rondun sign-in` or the app: the core uses that at once.
/// One change is one read, so another Deny is not followed by a question at every ask.
#[test]
fn a_new_sign_in_after_a_refusal_is_used_at_once() {
    let s = SignIns::new(Read::Refused);
    let m = Marked::for_core(&s);
    assert_eq!(s.token(), None);
    assert_eq!(s.token(), None);
    assert_eq!(s.reads(), 1, "asked once");
    m.change();
    for _ in 0..3 {
        assert!(matches!(s.core.sign_in(), SignIn::Unreadable(_)));
    }
    assert_eq!(s.reads(), 2, "refused again: once per change");
    s.read_as(Read::Token);
    *s.token.lock().unwrap() = "token-new".into();
    m.change();
    assert_eq!(s.token().as_deref(), Some("token-new"));
    assert_eq!(s.reads(), 3);
    assert_eq!(s.token().as_deref(), Some("token-new"));
    assert_eq!(s.reads(), 3, "nothing changed since");
}

/// A sign-out, and a sign-in as someone else, are seen at once too. An answer that is still on its
/// way when the change comes is about the sign-in before it.
#[test]
fn a_change_outdates_what_was_read_before_it() {
    let s = SignIns::new(Read::Token);
    let m = Marked::for_core(&s);
    assert_eq!(s.token().as_deref(), Some("token-ana"));
    s.read_as(Read::Nothing);
    m.change();
    assert!(matches!(s.core.sign_in(), SignIn::Out));
    assert_eq!(s.teams(), 0);
    s.read_as(Read::Waits);
    assert!(matches!(s.core.sign_in(), SignIn::Waiting));
    let before = s.reads();
    s.read_as(Read::Token);
    *s.token.lock().unwrap() = "token-bob".into();
    m.change();
    s.go_on.send(()).unwrap();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut seen = Vec::new();
    while seen.is_empty() && std::time::Instant::now() < end {
        std::thread::sleep(std::time::Duration::from_millis(10));
        seen.extend(s.token());
    }
    assert_eq!(seen, ["token-bob"], "the first answer is the new one");
    assert_eq!(s.reads(), before + 1);
}

/// The clock is set back while rondun waits to ask again: the wait gets no longer by that.
#[test]
fn a_clock_set_back_does_not_make_the_wait_after_a_refusal_longer() {
    let s = SignIns::new(Read::Refused);
    assert_eq!(s.token(), None);
    s.read_as(Read::Token);
    later(rules::Millis(-rules::Millis::HOUR.0));
    let token = s.token();
    later(rules::Millis::HOUR);
    assert_eq!(token.as_deref(), Some("token-ana"));
}

/// A round, and how many new repositories still wait for their first place after it.
async fn unplaced_after_a_round(s: &SignIns) -> usize {
    use local_core::local::Local as _;
    let mut backoff = local_core::backoff::Backoff::default();
    s.core.round(&mut backoff).await;
    s.core.local.to_place().unwrap().len()
}

fn new_repository(s: &SignIns) {
    let spec = store::RepositorySpec {
        root_key: "github:1001".into(),
        name: "shop".into(),
    };
    let added = s.core.local.with(|s, now| s.ensure_repository(&spec, now));
    added.unwrap();
}

/// Only a machine without a stored sign-in keeps a new repository to itself for good. While the
/// system asks the person, after they refused, and after the server refused the sign-in, the
/// repository waits: its team may be known in a moment.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_repository_is_placed_only_when_no_sign_in_is_stored() {
    let s = SignIns::new(Read::Refused);
    new_repository(&s);
    assert_eq!(unplaced_after_a_round(&s).await, 1, "refused by the person");
    later(local_core::run::SIGN_IN_ASK_AGAIN);
    s.read_as(Read::Waits);
    assert_eq!(unplaced_after_a_round(&s).await, 1, "the system asks");
    s.read_as(Read::Nothing);
    s.go_on.send(()).unwrap();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !matches!(s.core.sign_in(), SignIn::In(_)) && std::time::Instant::now() < end {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(s.teams(), 1, "nothing so far was a sign-out");
    // The person signs out.
    later(local_core::run::SIGN_IN_READ_EVERY);
    assert_eq!(unplaced_after_a_round(&s).await, 0, "no sign-in is stored");
    assert!(matches!(s.core.sign_in(), SignIn::Out));
    assert_eq!(s.teams(), 0);
}

/// The server refuses the stored sign-in: the person signs in again, and the repository waits for
/// that.
#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_the_server_refuses_places_nothing() {
    let fake = FakeServer::start().await;
    let s = SignIns::with(fake.url.clone(), Read::Token);
    new_repository(&s);
    assert_eq!(unplaced_after_a_round(&s).await, 1, "the 401 comes here");
    assert_eq!(unplaced_after_a_round(&s).await, 1);
    assert!(matches!(s.core.sign_in(), SignIn::Ended));
    assert!(
        s.core
            .sign_in()
            .server()
            .is_err_and(|r| r.code == rules::Code::SignedOut)
    );
    assert_eq!(s.teams(), 1);
}

/// Signed out before, the person signs in, and the system asks whether rondun may read the new
/// sign-in: the core knows of no sign-in, and may not say "signed out" while the question is open.
#[test]
fn a_new_sign_in_that_is_not_given_yet_is_not_signed_out() {
    let s = SignIns::new(Read::Nothing);
    assert!(matches!(s.core.sign_in(), SignIn::Out));
    s.read_as(Read::Waits);
    assert!(matches!(s.core.sign_in(), SignIn::Waiting));
    s.read_as(Read::Refused);
    s.core.told_signed_out();
    s.go_on.send(()).unwrap();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while matches!(s.core.sign_in(), SignIn::Waiting) && std::time::Instant::now() < end {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(s.token().as_deref(), Some("token-ana"));
}
