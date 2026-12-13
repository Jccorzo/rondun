//! The core's loops: a write through the socket is sent at once; with the server down the core
//! waits and says so; when it is back, a poke sends everything.

use api::requests::ClaimRequest;
use api::routes::Method;
use api::socket::{Hello, SocketMessage, SocketRequest};
use api::{MachineId, Version};
use local_core::local::LocalApi;
use local_core::memory::MemoryLocal;
use local_core::net::{NetConfig, Server, http_client};
use local_core::run::{Accept, Core};
use local_core::sync::Stop;
use rules::claim::ClaimStatus;
use std::sync::Arc;
use std::time::Duration;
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

async fn eventually(what: &str, mut check: impl FnMut() -> bool) {
    for _ in 0..400 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("{what} didn't happen");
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
    let core = Core::new(local.clone(), Box::new(move || Some(server.clone())), now);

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
    eventually("the join", || {
        local.home(&repo) == rules::repository::Home::Team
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
    eventually("the claim reaching the team", || {
        fake.holder(&shared) == Some((session.clone(), ClaimStatus::Live))
    })
    .await;

    // The server goes down: the core says so, and waits.
    fake.set_reachable(false);
    local.start_session(&repo, now());
    core.poke.notify_one();
    eventually("the core noticing", || {
        matches!(core.health.lock().unwrap().stopped, Some(Stop::NoAnswer(_)))
    })
    .await;
    assert_eq!(local.pending_count(), 1);

    // Back: a poke sends at once, whatever the wait was.
    fake.set_reachable(true);
    core.poke.notify_one();
    // The row goes out before the round ends; the health is set when it ends.
    eventually("the row going out and its round ending", || {
        local.pending_count() == 0 && core.health.lock().unwrap().stopped.is_none()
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
        let t = read.lock().unwrap().clone()?;
        Some(Server::new(http.clone(), &url, Some(t)))
    });
    let core = Core::new(local.clone(), find, now);
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let sync = tokio::spawn(core.clone().sync_loop(async {
        let _ = stop_rx.await;
    }));

    // Not signed in: nothing is sent.
    eventually("the core saying it is signed out", || {
        matches!(core.health.lock().unwrap().stopped, Some(Stop::SignedOut))
    })
    .await;
    assert_eq!(fake.count("join"), 0);

    // Signed in: it joins.
    *token.lock().unwrap() = Some(first);
    core.poke.notify_one();
    eventually("the join", || {
        local.home(&repo) == rules::repository::Home::Team
    })
    .await;
    // The round that joined has ended: until then the health still says "signed out" from
    // before, and the wait for the 401 below would end at once.
    eventually("the round that joined to end", || {
        core.health.lock().unwrap().stopped.is_none()
    })
    .await;

    // The machine is removed on the server: 401, and the core stops sending that token.
    fake.remove_machine(&machine);
    local.start_session(&repo, now());
    core.poke.notify_one();
    eventually("the 401", || {
        matches!(core.health.lock().unwrap().stopped, Some(Stop::SignedOut))
    })
    .await;
    let asked = fake.count("batch") + fake.count("feed");
    for _ in 0..3 {
        core.poke.notify_one();
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(fake.count("batch") + fake.count("feed"), asked);

    // Signed in again, as a new machine token: the row goes out.
    let second = fake.add_machine(&ana, &MachineId::new(new_id()), "mac again");
    *token.lock().unwrap() = Some(second);
    core.poke.notify_one();
    eventually("the row going out", || local.pending_count() == 0).await;

    stop_tx.send(()).unwrap();
    sync.await.unwrap();
}
