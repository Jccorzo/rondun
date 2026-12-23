//! The desktop app's People screen goes through the core's socket: the core forwards the team's
//! people and invitations (`members`, `invitation_create`, `invitation_resend`,
//! `invitation_revoke`) to the team server with the machine token, as the app
//! (`Surface::App`), and hands back what the server answered — a refusal with its body, and a
//! `rate_limited` one with `retry_after_ms`, because the app never sees the headers.

use api::socket::{Hello, HelloAnswer, SocketMessage, SocketRequest};
use api::{MachineId, Version};
use local_core::memory::MemoryLocal;
use local_core::net::{NetConfig, Server, http_client};
use local_core::socket::{Connection, serve};
use rules::actions::Surface;
use rules::limit::RateKind;
use rules::people::Role;
use serde_json::{Value, json};
use std::sync::Arc;
use testkit::server::{FakeServer, new_id};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, ReadHalf, WriteHalf};

/// The app's end of the socket; the feed's sender keeps the core's connection open.
type Client = (
    BufReader<ReadHalf<tokio::io::DuplexStream>>,
    WriteHalf<tokio::io::DuplexStream>,
    tokio::sync::broadcast::Sender<api::socket::SocketEvent>,
);

/// A core whose machine is signed in as `token`, and the app's end of its socket.
async fn app(fake: &FakeServer, token: String) -> Client {
    let (events_tx, events) = tokio::sync::broadcast::channel(4);
    let (client, core_end) = tokio::io::duplex(1 << 16);
    let server = Server::new(
        http_client(&NetConfig::default()).unwrap(),
        &fake.url,
        Some(token),
    );
    tokio::spawn(serve(
        core_end,
        Connection {
            api: Arc::new(MemoryLocal::new(MachineId::new(new_id()))),
            server: Some(server),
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
    let mut s = String::new();
    r.read_line(&mut s).await.unwrap();
    let hello: HelloAnswer = serde_json::from_str(&s).unwrap();
    assert!(hello.compatible);
    (r, w, events_tx)
}

async fn write(w: &mut (impl AsyncWriteExt + Unpin), v: &impl serde::Serialize) {
    let mut b = serde_json::to_vec(v).unwrap();
    b.push(b'\n');
    w.write_all(&b).await.unwrap();
}

/// Sends one request on the socket and returns the answer's status and body.
async fn ask(
    c: &mut Client,
    id: u64,
    route: &str,
    values: &[&str],
    body: Option<Value>,
) -> (u16, Value) {
    let r = api::routes::route(route).expect("a route");
    write(
        &mut c.1,
        &SocketRequest {
            id,
            method: r.method,
            path: api::routes::fill(r.path, values),
            body,
        },
    )
    .await;
    let mut s = String::new();
    c.0.read_line(&mut s).await.unwrap();
    let SocketMessage::Answer(a) = serde_json::from_str(&s).unwrap() else {
        panic!("an answer: {s}")
    };
    assert_eq!(a.id, id);
    (a.status, a.body)
}

#[tokio::test]
async fn the_people_routes_go_to_the_server_as_the_app() {
    let fake = FakeServer::start().await;
    let ana = fake.add_person("Ana");
    let team = fake.add_team(&ana);
    let token = fake.add_machine(&ana, &MachineId::new(new_id()), "mac");
    let mut c = app(&fake, token).await;

    let (status, body) = ask(&mut c, 1, "members", &[team.as_str()], None).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["members"][0]["person"]["name"], "Ana");
    let allowed: Vec<&str> = body["actions"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|a| a["allowed"] == true)
        .map(|a| a["action"].as_str().unwrap())
        .collect();
    assert_eq!(allowed, ["invite", "invite_by_email"]);

    let link = new_id();
    let (status, body) = ask(
        &mut c,
        2,
        "invitation_create",
        &[team.as_str()],
        Some(json!({"id": link, "role": "member"})),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    assert!(body["secret"].is_string(), "a link's secret, once: {body}");

    let by_email = new_id();
    let (status, body) = ask(
        &mut c,
        3,
        "invitation_create",
        &[team.as_str()],
        Some(json!({"id": by_email, "role": "admin", "email": "Bob@example.com"})),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    assert!(body.get("secret").is_none(), "{body}");
    assert_eq!(body["sent_count"], 1);

    let (status, body) = ask(&mut c, 4, "invitation_revoke", &[link.as_str()], None).await;
    assert_eq!(
        (status, &body["status"]),
        (200, &json!("revoked")),
        "{body}"
    );

    // Every call reached the server as the desktop app's.
    let app = api::surface_header_value(Surface::App).map(str::to_owned);
    for route in ["members", "invitation_create", "invitation_revoke"] {
        let seen = fake.surfaces(route);
        assert!(!seen.is_empty(), "{route}");
        assert!(seen.iter().all(|s| *s == app), "{route}: {seen:?}");
    }
}

#[tokio::test]
async fn a_refusal_comes_back_with_its_body() {
    let fake = FakeServer::start().await;
    let ana = fake.add_person("Ana");
    let team = fake.add_team(&ana);
    let bob = fake.add_person("Bob");
    fake.add_member(&team, &bob, Role::Member);
    let token = fake.add_machine(&ana, &MachineId::new(new_id()), "mac");
    let bobs = fake.add_machine(&bob, &MachineId::new(new_id()), "bob's mac");
    let mut c = app(&fake, token).await;

    let id = new_id();
    let (status, _) = ask(
        &mut c,
        1,
        "invitation_create",
        &[team.as_str()],
        Some(json!({"id": id, "role": "member", "email": "cy@example.com"})),
    )
    .await;
    assert_eq!(status, 201);

    // Revoked elsewhere: a revoke here is 409 with the invitation as it is now.
    fake.revoke_invitation(&api::InvitationId::new(id.clone()));
    let (status, body) = ask(&mut c, 2, "invitation_revoke", &[id.as_str()], None).await;
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["error"]["code"], "wrong_state");
    assert_eq!(body["current"]["about"], "invitation");
    assert_eq!(body["current"]["status"], "revoked");
    assert_eq!(body["error"]["message"], "This invitation was revoked.");

    // Opened, then accepted by Bob elsewhere: a revoke here says so, with who and when.
    let other = new_id();
    let (status, _) = ask(
        &mut c,
        3,
        "invitation_create",
        &[team.as_str()],
        Some(json!({"id": other, "role": "member"})),
    )
    .await;
    assert_eq!(status, 201);
    let other_id = api::InvitationId::new(other.clone());
    fake.open_invitation(&other_id);
    let (_, body) = ask(&mut c, 4, "members", &[team.as_str()], None).await;
    let listed = body["invitations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == other.as_str())
        .unwrap();
    assert!(listed["opened_at"].is_i64(), "{listed}");
    let cy = fake.add_person("Cy");
    fake.accept_invitation(&other_id, &cy);
    let (status, body) = ask(&mut c, 5, "invitation_revoke", &[other.as_str()], None).await;
    assert_eq!(status, 409, "{body}");
    assert_eq!(
        body["error"]["message"],
        "Cy accepted this invitation already."
    );
    assert_eq!(body["current"]["accepted_by"]["name"], "Cy");
    assert!(body["current"]["opened_at"].is_i64());

    // A member is not an admin: the server's reason comes back.
    let mut b = app(&fake, bobs).await;
    let (status, body) = ask(
        &mut b,
        1,
        "invitation_create",
        &[team.as_str()],
        Some(json!({"id": new_id(), "role": "member"})),
    )
    .await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(body["error"]["code"], "not_allowed");
    assert_eq!(body["error"]["message"], "Only an admin invites people.");
}

#[tokio::test]
async fn a_rate_limited_answer_keeps_its_wait() {
    let fake = FakeServer::start().await;
    let ana = fake.add_person("Ana");
    let team = fake.add_team(&ana);
    let token = fake.add_machine(&ana, &MachineId::new(new_id()), "mac");
    let mut c = app(&fake, token).await;

    // Sent again within its 10 minutes.
    let id = new_id();
    let (status, _) = ask(
        &mut c,
        1,
        "invitation_create",
        &[team.as_str()],
        Some(json!({"id": id, "role": "member", "email": "cy@example.com"})),
    )
    .await;
    assert_eq!(status, 201);
    let (status, body) = ask(
        &mut c,
        2,
        "invitation_resend",
        &[id.as_str()],
        Some(json!({"sent_count": 1})),
    )
    .await;
    assert_eq!(status, 429, "{body}");
    assert_eq!(body["error"]["code"], "rate_limited");
    assert_eq!(body["retry_after_ms"], 10 * 60_000, "{body}");

    // The team's invitations of the day.
    fake.rate_limit_once("invitation_create", RateKind::InvitationsPerTeamDay);
    let (status, body) = ask(
        &mut c,
        3,
        "invitation_create",
        &[team.as_str()],
        Some(json!({"id": new_id(), "role": "member"})),
    )
    .await;
    assert_eq!(status, 429, "{body}");
    assert!(
        body["retry_after_ms"].as_i64().is_some_and(|ms| ms > 0),
        "{body}"
    );
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("This team made 50 invitations today."),
        "{body}"
    );
}

#[tokio::test]
async fn sending_again_gives_a_fresh_48_hours() {
    let fake = FakeServer::start().await;
    let ana = fake.add_person("Ana");
    let team = fake.add_team(&ana);
    let token = fake.add_machine(&ana, &MachineId::new(new_id()), "mac");
    let mut c = app(&fake, token).await;

    let id = new_id();
    let (status, made) = ask(
        &mut c,
        1,
        "invitation_create",
        &[team.as_str()],
        Some(json!({"id": id, "role": "member", "email": "cy@example.com"})),
    )
    .await;
    assert_eq!(status, 201, "{made}");
    let made_at = fake.clock.now();
    assert_eq!(
        made["expires_at"],
        rules::people::invitation_expires_at(made_at).0,
        "{made}"
    );

    // 47 hours later, with an hour left, it is sent again: 48 hours from now.
    let resent_at = fake.clock.advance(rules::Millis::hours(47));
    let (status, body) = ask(
        &mut c,
        2,
        "invitation_resend",
        &[id.as_str()],
        Some(json!({"sent_count": 1})),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body["expires_at"],
        (resent_at + rules::Millis::hours(48)).0,
        "{body}"
    );

    // Past the first 48 hours it is still listed, with its new time.
    fake.clock.advance(rules::Millis::hours(2));
    let (_, members) = ask(&mut c, 3, "members", &[team.as_str()], None).await;
    assert_eq!(members["invitations"][0]["id"], id.as_str(), "{members}");
    assert_eq!(
        members["invitations"][0]["expires_at"],
        (resent_at + rules::Millis::hours(48)).0,
        "{members}"
    );
}
