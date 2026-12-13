//! The core against a real team server, when one is given; skipped otherwise.
//!
//! Set `AGENT_SYNC_TEST_SERVER` (its address), `AGENT_SYNC_TEST_TEAM` (a team's id) and
//! `AGENT_SYNC_TEST_MACHINES` (`machine-id=token,machine-id=token`: two machines of members of
//! that team). The repository is new on each run, so a server can be used again.
//!
//! - Both machines know #42; one is stopped half way (its first try reaches no server) and
//!   started again: one #42, and both machines map to it.
//! - One takes #42; the other is refused and told who holds it; its copy shows the holder.

use api::requests::ClaimRequest;
use api::{ClaimId, ItemId, MachineId, SessionId, TeamId};
use local_core::local::{Local, Settled};
use local_core::memory::MemoryLocal;
use local_core::net::{NetConfig, Server, http_client};
use local_core::sync::{Stop, Sync};
use rules::repository::Home;
use std::sync::Arc;

struct Given {
    url: String,
    team: TeamId,
    machines: Vec<(MachineId, String)>,
}

fn given() -> Option<Given> {
    let url = std::env::var("AGENT_SYNC_TEST_SERVER").ok()?;
    let team = std::env::var("AGENT_SYNC_TEST_TEAM").ok()?;
    let machines = std::env::var("AGENT_SYNC_TEST_MACHINES")
        .ok()?
        .split(',')
        .filter_map(|m| m.split_once('='))
        .map(|(id, token)| (MachineId::new(id.trim()), token.trim().to_owned()))
        .collect::<Vec<_>>();
    (machines.len() >= 2).then(|| Given {
        url,
        team: TeamId::new(team),
        machines,
    })
}

fn now() -> rules::Millis {
    let since = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    rules::Millis(since.as_millis() as i64)
}

#[tokio::test]
async fn two_machines_join_once_and_one_holds_42() {
    let Some(g) = given() else {
        eprintln!("skipped: AGENT_SYNC_TEST_SERVER, _TEAM and _MACHINES are not set");
        return;
    };
    let http = http_client(&NetConfig::from_env().unwrap()).unwrap();
    // A repository nobody has used: a GitHub number from the clock.
    let root_key = format!("github:{}", 900_000_000 + now().0 % 100_000_000);
    let mut machines = Vec::new();
    for (id, token) in &g.machines[..2] {
        let local = Arc::new(MemoryLocal::new(id.clone()));
        let repo = local.add_repository(&root_key, "shop");
        let issue = local.add_item(&repo, Some(42), "Fix the login page");
        local
            .start_join(&repo, &g.team, std::slice::from_ref(&issue))
            .unwrap();
        let server = Server::new(http.clone(), &g.url, Some(token.clone()));
        machines.push((local, repo, issue, server));
    }

    // Ana joins. Bob's first try reaches no server (a closed port); his next core sends the
    // same rows again.
    let (ana, ana_repo, ana_issue, ana_server) = &machines[0];
    let (bob, bob_repo, bob_issue, bob_server) = &machines[1];
    Sync::new(ana.clone(), ana_server.clone())
        .round()
        .await
        .unwrap();
    let nowhere = Server::new(http.clone(), "http://127.0.0.1:9", None);
    assert!(matches!(
        Sync::new(bob.clone(), nowhere).round().await,
        Err(Stop::NoAnswer(_))
    ));
    Sync::new(bob.clone(), bob_server.clone())
        .round()
        .await
        .unwrap();
    assert_eq!(ana.home(ana_repo), Home::Team);
    assert_eq!(bob.home(bob_repo), Home::Team);
    assert_eq!(ana.team_repository(ana_repo), bob.team_repository(bob_repo));
    let shared: ItemId = ana.shared_id(ana_issue).unwrap();
    assert_eq!(bob.shared_id(bob_issue), Some(shared.clone()));

    // Both agents start; Ana takes #42 first.
    let (ana_session, _) = ana.start_session(ana_repo, now());
    let (bob_session, _) = bob.start_session(bob_repo, now());
    let claim = |m: &MemoryLocal, repo, item: &ItemId, session: &SessionId| {
        m.request(
            repo,
            "claim",
            vec![ClaimId::new(uuid()).as_str().to_owned()],
            serde_json::to_value(ClaimRequest {
                item: item.clone(),
                session: session.clone(),
            })
            .unwrap(),
        )
    };
    let ana_claim = claim(ana, ana_repo, ana_issue, &ana_session);
    Sync::new(ana.clone(), ana_server.clone())
        .round()
        .await
        .unwrap();
    assert!(matches!(
        ana.outcome(ana_claim).unwrap(),
        Some(Settled::Accepted(_))
    ));
    let bob_claim = claim(bob, bob_repo, bob_issue, &bob_session);
    Sync::new(bob.clone(), bob_server.clone())
        .round()
        .await
        .unwrap();
    let Some(Settled::Refused(body)) = bob.outcome(bob_claim).unwrap() else {
        panic!("Bob's claim is refused")
    };
    assert_eq!(body.error.code.known(), Some(rules::Code::ItemTaken));

    // Bob's copy of the board says Ana holds it.
    let (board, _, _) = bob.copy(bob_repo).expect("a copy");
    let item = board.items.iter().find(|i| i.id == shared).expect("#42");
    assert_eq!(item.holder.as_ref().map(|h| &h.session), Some(&ana_session));
}

fn uuid() -> String {
    testkit::server::new_id()
}
