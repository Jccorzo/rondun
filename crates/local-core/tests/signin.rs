//! Signing a machine in with a code approved in the browser, against the test server.

use api::requests::Board;
use api::{MachineId, RepositoryId};
use local_core::net::{NetConfig, Reply, Server, http_client};
use local_core::signin::{SignInError, sign_in};
use rules::Millis;
use std::time::Duration;
use testkit::server::{FakeServer, new_id};

fn server(fake: &FakeServer, token: Option<String>) -> Server {
    Server::new(
        http_client(&NetConfig::default()).unwrap(),
        &fake.url,
        token,
    )
}

#[tokio::test]
async fn an_approved_code_gives_a_token_once_and_the_token_works() {
    let fake = std::sync::Arc::new(FakeServer::start().await);
    let ana = fake.add_person("Ana");
    let team = fake.add_team(&ana);
    let machine = MachineId::new(new_id());

    let approver = {
        let (fake, ana) = (fake.clone(), ana.clone());
        tokio::spawn(async move {
            loop {
                if let Some(code) = fake.waiting_sign_in() {
                    fake.approve_sign_in(&code, &ana).unwrap();
                    return code;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
    };
    let mut shown = None;
    let token = sign_in(
        &server(&fake, None),
        &machine,
        "ana-mac",
        Duration::from_millis(5),
        |c| shown = Some((c.code.clone(), c.approve_url.clone())),
    )
    .await
    .unwrap();
    let code = approver.await.unwrap();
    let (shown_code, url) = shown.unwrap();
    assert_eq!(shown_code, code);
    assert!(url.contains(&code));
    assert_eq!(token.person.name, "Ana");

    // The token works for the team's routes.
    let signed_in = server(&fake, Some(token.token.clone()));
    let repo = RepositoryId::new(new_id());
    let reply: Reply<Board> = signed_in
        .route::<(), _>("board", &[team.as_str(), repo.as_str()], None, None)
        .await;
    assert!(
        matches!(&reply, Reply::Refused { status: 404, .. }),
        "a member, and the repository isn't there yet: {reply:?}"
    );

    // The same code can't give a second token.
    let again: Reply<api::requests::MachineToken> = server(&fake, None)
        .route(
            "sign_in_use",
            &[&code],
            None,
            Some(&api::requests::SignInUse {
                machine: machine.clone(),
            }),
        )
        .await;
    assert!(
        matches!(again, Reply::Refused { status: 409, .. }),
        "{again:?}"
    );

    // A removed machine is signed out at its next request.
    fake.remove_machine(&machine);
    let reply: Reply<Board> = signed_in
        .route::<(), _>("board", &[team.as_str(), repo.as_str()], None, None)
        .await;
    assert_eq!(reply, Reply::SignedOut);
}

#[tokio::test]
async fn a_code_nobody_approves_runs_out() {
    let fake = std::sync::Arc::new(FakeServer::start().await);
    let clock = fake.clock.clone();
    let mover = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        clock.advance(Millis::minutes(11));
    });
    let err = sign_in(
        &server(&fake, None),
        &MachineId::new(new_id()),
        "bob-mac",
        Duration::from_millis(5),
        |_| {},
    )
    .await
    .unwrap_err();
    mover.await.unwrap();
    assert_eq!(err, SignInError::Expired);
}

#[tokio::test]
async fn no_server_is_no_answer() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let s = Server::new(http_client(&NetConfig::default()).unwrap(), &url, None);
    let err = sign_in(
        &s,
        &MachineId::new(new_id()),
        "m",
        Duration::from_millis(1),
        |_| {},
    )
    .await
    .unwrap_err();
    assert!(matches!(err, SignInError::NoAnswer(_)));
}
