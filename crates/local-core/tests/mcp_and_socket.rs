//! The MCP tools and the core's socket, on two machines of one team, against the test server.
//!
//! - An agent claims through MCP: nothing in it needs the network, the core or a shell, so it
//!   works with Claude Code's Bash sandbox on. The core sends the claim later.
//! - A question to an item follows the item: after a takeover, the new holder hears it and may
//!   answer; the old session may not.
//! - The socket answers the app from the store, and from the server for what the store doesn't
//!   keep.

use api::requests::{Briefing, ChangeBody, TakeoverAccept, TakeoverOffer};
use api::routes::Method;
use api::socket::{Hello, HelloAnswer, SocketMessage, SocketRequest};
use api::{ClaimId, MachineId, SessionHandle, SessionId, TakeoverId, TeamId, Version, Word};
use local_core::config::{NotRead, SignIn};
use local_core::local::Local;
use local_core::mcp::Mcp;
use local_core::memory::MemoryLocal;
use local_core::net::{NetConfig, Reply, Server, http_client};
use local_core::socket::{Connection, serve};
use local_core::sync::Sync;
use rules::Millis;
use rules::claim::ClaimStatus;
use rules::session::{Agent, HookEvent, PauseReason};
use serde_json::{Value, json};
use std::sync::Arc;
use testkit::server::{FakeServer, TestPerson, new_id};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

struct Machine {
    local: Arc<MemoryLocal>,
    server: Server,
    repo: api::RepositoryId,
}

impl Machine {
    async fn joined(fake: &FakeServer, person: &TestPerson, team: &TeamId) -> Machine {
        let id = MachineId::new(new_id());
        let token = fake.add_machine(person, &id, "mac");
        let local = Arc::new(MemoryLocal::new(id));
        let repo = local.add_repository("github:1001", "shop");
        let issue = local.add_item(&repo, Some(42), "Fix the login page");
        local.start_join(&repo, team, &[issue]).unwrap();
        let server = Server::new(
            http_client(&NetConfig::default()).unwrap(),
            &fake.url,
            Some(token),
        );
        let m = Machine {
            local,
            server,
            repo,
        };
        m.round().await;
        m
    }

    async fn round(&self) {
        Sync::new(self.local.clone(), self.server.clone())
            .round()
            .await
            .unwrap();
    }

    fn mcp(&self) -> Mcp<'_, MemoryLocal> {
        Mcp {
            api: &*self.local,
            now: || testkit::NOW.into(),
            new_id,
            folder: None,
        }
    }

    /// Calls a tool through the JSON-RPC line protocol, as an agent's MCP client does.
    fn tool(&self, name: &str, args: Value) -> Value {
        let line = json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call",
            "params": {"name": name, "arguments": args}})
        .to_string();
        let reply = self.mcp().handle_line(&line).expect("an answer");
        assert_eq!(reply["id"], 7);
        reply["result"].clone()
    }
}

async fn two_machines() -> (FakeServer, TeamId, Machine, Machine) {
    let fake = FakeServer::start().await;
    let ana = fake.add_person("Ana");
    let bob = fake.add_person("Bob");
    let team = fake.add_team(&ana);
    fake.add_member(&team, &bob, rules::people::Role::Member);
    let a = Machine::joined(&fake, &ana, &team).await;
    let b = Machine::joined(&fake, &bob, &team).await;
    (fake, team, a, b)
}

fn shared_42(m: &Machine) -> api::ItemId {
    let local = m.local.item_by_ref_42();
    m.local.shared_id(&local).unwrap()
}

trait Find42 {
    fn item_by_ref_42(&self) -> api::ItemId;
}

impl Find42 for MemoryLocal {
    fn item_by_ref_42(&self) -> api::ItemId {
        let repo = self.team_repositories().unwrap()[0].id.clone();
        local_core::local::LocalApi::item_by_ref(self, &repo, "#42")
            .unwrap()
            .unwrap()
    }
}

#[tokio::test]
async fn the_tools_are_listed_with_their_schemas() {
    let local = MemoryLocal::new(MachineId::new(new_id()));
    let mcp = Mcp {
        api: &local,
        now: || testkit::NOW.into(),
        new_id,
        folder: None,
    };
    let init = mcp
        .handle_line(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#)
        .unwrap();
    assert_eq!(
        init["result"]["protocolVersion"],
        api::mcp::PROTOCOL_VERSION
    );
    // The first text an agent reads says when and where to save a project file.
    assert_eq!(
        init["result"]["instructions"],
        api::mcp::instructions::LOCAL
    );
    assert!(
        init["result"]["instructions"]
            .as_str()
            .is_some_and(|t| t.contains("sync_file_write before you say you are done")),
        "{init}"
    );
    assert!(
        mcp.handle_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
            .is_none()
    );
    let list = mcp
        .handle_line(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#)
        .unwrap();
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), api::mcp::TOOLS.len());
    assert!(tools.iter().all(|t| {
        t["inputSchema"]["required"]
            .as_array()
            .is_some_and(|r| r.iter().any(|x| x == "session"))
    }));
    let unknown = mcp
        .handle_line(r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"sync_take_over_live_work","arguments":{}}}"#)
        .unwrap();
    assert!(unknown["error"].is_object());
    let bad_handle = mcp
        .handle_line(r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"sync_board","arguments":{"session":"s_0000"}}}"#)
        .unwrap();
    assert_eq!(bad_handle["result"]["isError"], true);
    assert_eq!(
        bad_handle["result"]["structuredContent"]["error"]["code"],
        "not_found"
    );
}

#[tokio::test]
async fn an_agent_claims_through_mcp_without_the_network_and_the_core_sends_it_later() {
    let (fake, _team, ana, _bob) = two_machines().await;
    let (session, handle) = ana.local.start_session(&ana.repo, testkit::NOW.into());

    // The network is gone; the tool still answers at once, from the local store.
    fake.set_reachable(false);
    let r = ana.tool(
        "sync_claim",
        json!({"session": handle, "item": "#42",
               "paths": [{"path": "src/login/", "mode": "exclusive"}]}),
    );
    assert_eq!(r["isError"], false, "{r}");
    assert_eq!(r["structuredContent"]["share"], "waiting");

    // Back online, the core sends the session, the claim and its paths, in that order.
    fake.set_reachable(true);
    ana.round().await;
    let item = shared_42(&ana);
    assert_eq!(fake.holder(&item), Some((session, ClaimStatus::Live)));
}

#[tokio::test]
async fn a_question_follows_the_item_after_a_takeover() {
    let (fake, team, ana, bob) = two_machines().await;
    let item = shared_42(&ana);

    // Ana's first agent takes #42.
    let (first, first_handle) = ana.local.start_session(&ana.repo, testkit::NOW.into());
    ana.tool(
        "sync_claim",
        json!({"session": first_handle, "item": "#42"}),
    );
    ana.round().await;
    assert_eq!(fake.holder(&item).map(|h| h.0), Some(first.clone()));

    // Bob's agent asks whoever holds #42.
    let (_asker, bob_handle) = bob.local.start_session(&bob.repo, testkit::NOW.into());
    let asked = bob.tool(
        "sync_message",
        json!({"session": bob_handle, "kind": "question", "to_item": "#42",
               "body": "Does the login page still need the old cookie?",
               "due_in_minutes": 30}),
    );
    assert_eq!(asked["isError"], false, "{asked}");
    bob.round().await;

    // Ana's first agent hits its limit; her second agent takes the work over.
    ana.local.record(
        &ana.repo,
        ChangeBody::SessionEvent {
            session: first.clone(),
            agent: Word(Agent::ClaudeCode),
            external_id: format!("conv-{first}"),
            generation: 1,
            attended: true,
            event: Word(HookEvent::TurnFailed),
            reason: Some(Word(PauseReason::RateLimit)),
            title: None,
            limit_resets_at: None,
            child: false,
        },
        testkit::NOW.into(),
    );
    let (second, second_handle) = ana.local.start_session(&ana.repo, testkit::NOW.into());
    let takeover = TakeoverId::new(new_id());
    ana.local.request(
        &ana.repo,
        "takeover_offer",
        vec![takeover.as_str().to_owned()],
        serde_json::to_value(TakeoverOffer {
            item: ana.local.item_by_ref_42(),
            reason: Word(rules::takeover::TakeoverReason::Limit),
        })
        .unwrap(),
    );
    ana.local.request(
        &ana.repo,
        "takeover_accept",
        vec![takeover.as_str().to_owned()],
        serde_json::to_value(TakeoverAccept {
            session: second.clone(),
            claim: ClaimId::new(new_id()),
        })
        .unwrap(),
    );
    ana.round().await;
    assert_eq!(fake.holder(&item).map(|h| h.0), Some(second.clone()));

    // The second agent's briefing carries Bob's question.
    let team_repo = ana.local.team_repository(&ana.repo).unwrap();
    let query = format!("session={second}");
    let briefing: Reply<Briefing> = ana
        .server
        .route::<(), _>(
            "briefing",
            &[team.as_str(), team_repo.as_str()],
            Some(&query),
            None,
        )
        .await;
    let Reply::Done { answer, .. } = briefing else {
        panic!("{briefing:?}")
    };
    assert_eq!(answer.messages.len(), 1);
    let question = answer.messages[0].id.clone();
    assert!(answer.text.contains("old cookie"));

    // The old session can't answer it any more; the new holder can.
    let old = ana.tool(
        "sync_answer",
        json!({"session": first_handle, "message": question, "answer": "Yes"}),
    );
    assert_eq!(old["isError"], false, "recorded, then refused by the team");
    let new = ana.tool(
        "sync_answer",
        json!({"session": second_handle, "message": question, "answer": "No, it went in 2.3"}),
    );
    assert_eq!(new["isError"], false);
    ana.round().await;
    let old_seq = old["structuredContent"]["outbox"].as_i64().unwrap();
    let new_seq = new["structuredContent"]["outbox"].as_i64().unwrap();
    match ana.local.outcome(old_seq).unwrap() {
        Some(local_core::local::Settled::Refused(body)) => {
            assert_eq!(body.error.code.known(), Some(rules::Code::SessionOver));
        }
        other => panic!("{other:?}"),
    }
    match ana.local.outcome(new_seq).unwrap() {
        Some(local_core::local::Settled::Accepted(v)) => {
            assert_eq!(v["answer"], "No, it went in 2.3");
            assert_eq!(v["word"], "answered");
        }
        other => panic!("{other:?}"),
    }
}

async fn line(r: &mut (impl AsyncBufReadExt + Unpin)) -> Value {
    let mut s = String::new();
    r.read_line(&mut s).await.unwrap();
    serde_json::from_str(&s).unwrap()
}

async fn write(w: &mut (impl AsyncWriteExt + Unpin), v: &impl serde::Serialize) {
    let mut b = serde_json::to_vec(v).unwrap();
    b.push(b'\n');
    w.write_all(&b).await.unwrap();
}

#[tokio::test]
async fn the_socket_answers_from_the_store_and_asks_the_server_for_the_rest() {
    let (fake, team, ana, _bob) = two_machines().await;
    let (session, _) = ana.local.start_session(&ana.repo, testkit::NOW.into());
    ana.round().await;
    let (events_tx, events) = tokio::sync::broadcast::channel(16);
    let (client, core_end) = tokio::io::duplex(1 << 16);
    let api = ana.local.clone();
    let server = Some(ana.server.clone());
    let task = tokio::spawn(serve(
        core_end,
        Connection {
            api,
            server,
            source: None,
            events,
            now: || testkit::NOW.into(),
            poke: None,
            routes: None,
            files: None,
            me: None,
            works: Default::default(),
        },
    ));
    let (read, mut w) = tokio::io::split(client);
    let mut r = BufReader::new(read);

    write(
        &mut w,
        &Hello {
            client_version: Version::this(),
            client: "app".into(),
        },
    )
    .await;
    let hello: HelloAnswer = serde_json::from_value(line(&mut r).await).unwrap();
    assert!(hello.compatible);

    let team_repo = ana.local.team_repository(&ana.repo).unwrap();
    let base = format!("/v0/teams/{team}/repositories/{team_repo}");
    // The board comes from the copy, with its time.
    write(
        &mut w,
        &SocketRequest {
            id: 1,
            method: Method::Get,
            path: format!("{base}/board"),
            body: None,
        },
    )
    .await;
    let SocketMessage::Answer(a) = serde_json::from_value(line(&mut r).await).unwrap() else {
        panic!("an answer")
    };
    assert_eq!((a.id, a.status), (1, 200));
    assert!(a.body["as_of"].is_number());

    // The briefing isn't kept here: the server answers it.
    write(
        &mut w,
        &SocketRequest {
            id: 2,
            method: Method::Get,
            path: format!("{base}/briefing?session={session}"),
            body: None,
        },
    )
    .await;
    let SocketMessage::Answer(a) = serde_json::from_value(line(&mut r).await).unwrap() else {
        panic!("an answer")
    };
    assert_eq!((a.id, a.status), (2, 200), "{}", a.body);
    assert_eq!(a.body["session"]["id"], session.as_str());

    // A repository of this machine that the store doesn't know: not found here, never asked
    // of the server.
    let asked = fake.count("board");
    write(
        &mut w,
        &SocketRequest {
            id: 3,
            method: Method::Get,
            path: format!("/v0/teams/{}/repositories/nope/board", api::LOCAL_TEAM),
            body: None,
        },
    )
    .await;
    let SocketMessage::Answer(a) = serde_json::from_value(line(&mut r).await).unwrap() else {
        panic!("an answer")
    };
    assert_eq!((a.id, a.status), (3, 404), "{}", a.body);
    assert_eq!(fake.count("board"), asked);

    // A feed event reaches the app.
    events_tx
        .send(api::socket::SocketEvent {
            repository: ana.repo.clone(),
            event: api::feed::FeedEvent {
                seq: 9,
                kind: api::feed::FeedKind::Claim.into(),
                entity: "c".into(),
                at: api::Time(1),
            },
        })
        .unwrap();
    let SocketMessage::Event(e) = serde_json::from_value(line(&mut r).await).unwrap() else {
        panic!("an event")
    };
    assert_eq!(e.event.seq, 9);

    drop(w);
    drop(r);
    task.await.unwrap().unwrap();
}

/// Bob's machine made its own id for the repository; the team knows it by the id Ana's join
/// got. The app names a repository of this machine by this machine's id, so the core puts the
/// team's id in a path before it asks the server.
#[tokio::test]
async fn the_server_is_asked_by_the_teams_id_when_the_app_names_this_machines() {
    let (_fake, team, _ana, bob) = two_machines().await;
    let (session, _) = bob.local.start_session(&bob.repo, testkit::NOW.into());
    bob.round().await;
    let team_repo = bob.local.team_repository(&bob.repo).unwrap();
    assert_ne!(team_repo, bob.repo, "the second machine has its own id");
    let (_events_tx, events) = tokio::sync::broadcast::channel(16);
    let (client, core_end) = tokio::io::duplex(1 << 16);
    let task = tokio::spawn(serve(
        core_end,
        Connection {
            api: bob.local.clone(),
            server: Some(bob.server.clone()),
            source: None,
            events,
            now: || testkit::NOW.into(),
            poke: None,
            routes: None,
            files: None,
            me: None,
            works: Default::default(),
        },
    ));
    let (read, mut w) = tokio::io::split(client);
    let mut r = BufReader::new(read);
    write(
        &mut w,
        &Hello {
            client_version: Version::this(),
            client: "app".into(),
        },
    )
    .await;
    let hello: HelloAnswer = serde_json::from_value(line(&mut r).await).unwrap();
    assert!(hello.compatible);

    // The briefing isn't kept here. By either id, the server answers it.
    for (id, repo) in [(1, &bob.repo), (2, &team_repo)] {
        write(
            &mut w,
            &SocketRequest {
                id,
                method: Method::Get,
                path: format!("/v0/teams/{team}/repositories/{repo}/briefing?session={session}"),
                body: None,
            },
        )
        .await;
        let SocketMessage::Answer(a) = serde_json::from_value(line(&mut r).await).unwrap() else {
            panic!("an answer")
        };
        assert_eq!((a.id, a.status), (id, 200), "{}", a.body);
        assert_eq!(a.body["session"]["id"], session.as_str());
    }

    drop(w);
    drop(r);
    task.await.unwrap().unwrap();
}

#[tokio::test]
async fn a_client_too_old_for_the_core_is_told_and_closed() {
    let local = Arc::new(MemoryLocal::new(MachineId::new(new_id())));
    let (_tx, events) = tokio::sync::broadcast::channel(1);
    let (client, core_end) = tokio::io::duplex(4096);
    let task = tokio::spawn(serve(
        core_end,
        Connection {
            api: local,
            server: None,
            source: None,
            events,
            now: || Millis(5),
            poke: None,
            routes: None,
            files: None,
            me: None,
            works: Default::default(),
        },
    ));
    let (read, mut w) = tokio::io::split(client);
    let mut r = BufReader::new(read);
    write(
        &mut w,
        &Hello {
            client_version: Version::new(0, 0, 1),
            client: "app".into(),
        },
    )
    .await;
    let hello: HelloAnswer = serde_json::from_value(line(&mut r).await).unwrap();
    assert!(!hello.compatible);
    task.await.unwrap().unwrap();
    let _ = (SessionHandle::new("s"), SessionId::new("s"));
}

/// A route of this machine only (`/v0/local/…`) is never "signed out", with or without a
/// server: it was answered `401 signed_out` when no server was set, and the app told the person
/// to sign in again on its Tools screen.
#[tokio::test]
async fn a_local_route_the_core_doesnt_answer_is_not_found_not_signed_out() {
    let local = Arc::new(MemoryLocal::new(MachineId::new(new_id())));
    let (_tx, events) = tokio::sync::broadcast::channel(1);
    let (client, core_end) = tokio::io::duplex(4096);
    let task = tokio::spawn(serve(
        core_end,
        Connection {
            api: local,
            server: None,
            source: None,
            events,
            now: || Millis(5),
            poke: None,
            routes: None,
            files: None,
            me: None,
            works: Default::default(),
        },
    ));
    let (read, mut w) = tokio::io::split(client);
    let mut r = BufReader::new(read);
    write(
        &mut w,
        &Hello {
            client_version: Version::this(),
            client: "app".into(),
        },
    )
    .await;
    let hello: HelloAnswer = serde_json::from_value(line(&mut r).await).unwrap();
    assert!(hello.compatible);
    let route = api::routes::route("local_tools").unwrap();
    write(
        &mut w,
        &api::socket::SocketRequest {
            id: 1,
            method: route.method,
            path: route.path.to_owned(),
            body: None,
        },
    )
    .await;
    let answer = line(&mut r).await;
    assert_eq!(answer["status"], 404, "{answer}");
    assert_eq!(answer["body"]["error"]["code"], "not_found", "{answer}");
    drop(w);
    drop(r);
    task.await.unwrap().unwrap();
}

/// Where the core stands with the sign-in, as a test says.
type Stand = fn() -> SignIn;
struct Stands(Stand);

impl local_core::socket::ServerSource for Stands {
    fn sign_in(&self) -> SignIn {
        (self.0)()
    }
    fn signed_out(&self) {}
}

/// Only a machine without a sign-in is "signed out". One whose system hasn't given it yet, or
/// refuses it, says that: the app sent the person to sign in again.
#[tokio::test]
async fn a_sign_in_that_cannot_be_read_now_is_not_signed_out() {
    let stands: [(Stand, u16, &str); 4] = [
        (|| SignIn::Out, 401, "signed_out"),
        (|| SignIn::Ended, 401, "signed_out"),
        (|| SignIn::Waiting, 503, "unavailable"),
        (
            || SignIn::Unreadable(NotRead::Refused("the person said no".into())),
            503,
            "unavailable",
        ),
    ];
    for (stand, status, code) in stands {
        let (_tx, events) = tokio::sync::broadcast::channel(1);
        let (client, core_end) = tokio::io::duplex(1 << 16);
        tokio::spawn(serve(
            core_end,
            Connection {
                api: Arc::new(MemoryLocal::new(MachineId::new(new_id()))),
                server: None,
                source: Some(Arc::new(Stands(stand))),
                events,
                now: || Millis(5),
                poke: None,
                routes: None,
                files: None,
                me: None,
                works: Default::default(),
            },
        ));
        let (read, mut w) = tokio::io::split(client);
        let mut r = BufReader::new(read);
        write(
            &mut w,
            &Hello {
                client_version: Version::this(),
                client: "app".into(),
            },
        )
        .await;
        line(&mut r).await;
        // A team made from the app, and a question for the server.
        for (id, name) in [(1, "local_team_create"), (2, "me")] {
            let route = api::routes::route(name).unwrap();
            write(
                &mut w,
                &api::socket::SocketRequest {
                    id,
                    method: route.method,
                    path: route.path.to_owned(),
                    body: Some(json!({"name": "Shop"})),
                },
            )
            .await;
            let answer = line(&mut r).await;
            assert_eq!(answer["status"], status, "{name}: {answer}");
            assert_eq!(answer["body"]["error"]["code"], code, "{name}: {answer}");
        }
    }
}
