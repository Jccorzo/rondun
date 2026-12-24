//! Claims and takeover between two machines, with an encrypted checkpoint, against the test
//! server.
//!
//! - Two machines take one item at once: one wins, the other is told who holds it.
//! - The holder's checkpoint is uploaded encrypted; the other machine takes the work over and
//!   opens the checkpoint's files as they were.
//! - The old session is refused from then on.

use api::requests::{ChangeBody, ClaimRequest, TakeoverAccept, TakeoverOffer};
use api::{ClaimId, Current, ItemId, MachineId, SessionId, TakeoverId, TeamId, Word};
use local_core::local::{LocalApi, Settled};
use local_core::memory::MemoryLocal;
use local_core::net::{NetConfig, Server, http_client};
use local_core::sync::Sync;
use local_core::upload::{self, PlainFile, TransferError};
use rules::checkpoint::CheckpointMode;
use rules::session::{Agent, HookEvent, PauseReason};
use std::sync::Arc;
use testkit::server::{FakeServer, TestPerson, new_id};

struct Machine {
    local: Arc<MemoryLocal>,
    server: Server,
    repo: api::RepositoryId,
    team: TeamId,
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
            team: team.clone(),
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

    fn issue(&self) -> ItemId {
        self.local.item_by_ref(&self.repo, "#42").unwrap().unwrap()
    }

    fn shared(&self) -> ItemId {
        self.local.shared_id(&self.issue()).unwrap()
    }

    fn segments(&self) -> (String, String) {
        (
            self.team.as_str().to_owned(),
            self.local
                .team_repository(&self.repo)
                .unwrap()
                .as_str()
                .to_owned(),
        )
    }

    fn claim(&self, session: &SessionId) -> i64 {
        self.local.request(
            &self.repo,
            "claim",
            vec![new_id()],
            serde_json::to_value(ClaimRequest {
                item: self.issue(),
                session: session.clone(),
            })
            .unwrap(),
        )
    }

    fn event(&self, session: &SessionId, event: HookEvent, reason: Option<PauseReason>) -> i64 {
        self.local.record(
            &self.repo,
            ChangeBody::SessionEvent {
                session: session.clone(),
                agent: Word(Agent::ClaudeCode),
                external_id: format!("conv-{session}"),
                generation: 1,
                attended: true,
                event: Word(event),
                reason: reason.map(Word),
                title: None,
                limit_resets_at: None,
                child: false,
            },
            testkit::NOW.into(),
        )
    }
}

fn refusal_code(outcome: Option<Settled>) -> Option<rules::Code> {
    match outcome {
        Some(Settled::Refused(body)) => body.error.code.known(),
        _ => None,
    }
}

#[tokio::test]
async fn one_wins_the_other_sees_who_then_takes_over_with_the_saved_work() {
    let fake = FakeServer::start().await;
    let ana_person = fake.add_person("Ana");
    let bob_person = fake.add_person("Bob");
    let team = fake.add_team(&ana_person);
    fake.add_member(&team, &bob_person, rules::people::Role::Member);
    let ana = Machine::joined(&fake, &ana_person, &team).await;
    let bob = Machine::joined(&fake, &bob_person, &team).await;
    let item = ana.shared();
    assert_eq!(item, bob.shared());

    // Both take #42 at the same moment.
    let (ana_session, _) = ana.local.start_session(&ana.repo, testkit::NOW.into());
    let (bob_session, _) = bob.local.start_session(&bob.repo, testkit::NOW.into());
    let ana_claim = ana.claim(&ana_session);
    let bob_claim = bob.claim(&bob_session);
    tokio::join!(ana.round(), bob.round());
    use local_core::local::Local;
    let (winner, loser, loser_seq, winner_session) = match (
        ana.local.outcome(ana_claim).unwrap(),
        bob.local.outcome(bob_claim).unwrap(),
    ) {
        (Some(Settled::Accepted(_)), refused) => (&ana, refused, bob_claim, &ana_session),
        (refused, Some(Settled::Accepted(_))) => (&bob, refused, ana_claim, &bob_session),
        other => panic!("one claim wins: {other:?}"),
    };
    let _ = loser_seq;
    // The loser hears who holds it, in the same answer.
    let Some(Settled::Refused(body)) = loser else {
        panic!("the other is refused")
    };
    assert_eq!(body.error.code.known(), Some(rules::Code::ItemTaken));
    let Some(Current::Item(current)) = body.current else {
        panic!("the refusal carries the item")
    };
    assert_eq!(
        current.holder.as_ref().map(|h| &h.session),
        Some(winner_session)
    );
    let loser_machine = if std::ptr::eq(winner, &ana) {
        &bob
    } else {
        &ana
    };
    let loser_session = if std::ptr::eq(winner, &ana) {
        &bob_session
    } else {
        &ana_session
    };

    // The winner saves its work: uploaded encrypted, then committed.
    let bundle = b"PACK uncommitted work: src/login.rs changed".to_vec();
    let (team_seg, repo_seg) = winner.segments();
    let saved = upload::Outgoing {
        session: winner_session.clone(),
        seq: 1,
        item: Some(item.clone()),
        mode: CheckpointMode::Code,
        base_sha: "4b825dc642cb6eb9a060e54bf8d69288fbee4904".into(),
        facts: serde_json::json!({"goal": "fix the login page", "next": "run the tests"}),
        files: vec![PlainFile {
            name: "code.bundle".into(),
            bytes: bundle.clone(),
        }],
    };
    let stored = upload::upload(&winner.server, &team_seg, &repo_seg, &saved)
        .await
        .unwrap();
    assert_eq!(
        stored.state.known(),
        Some(rules::checkpoint::CheckpointState::Stored)
    );
    // Sending it again changes nothing.
    let again = upload::upload(&winner.server, &team_seg, &repo_seg, &saved)
        .await
        .unwrap();
    assert_eq!(again, stored);

    // The winner's agent hits its limit; the other machine takes the work over.
    winner.event(
        winner_session,
        HookEvent::TurnFailed,
        Some(PauseReason::RateLimit),
    );
    winner.round().await;
    let takeover = TakeoverId::new(new_id());
    let loser_issue = loser_machine.issue();
    loser_machine.local.request(
        &loser_machine.repo,
        "takeover_offer",
        vec![takeover.as_str().to_owned()],
        serde_json::to_value(TakeoverOffer {
            item: loser_issue,
            reason: Word(rules::takeover::TakeoverReason::Limit),
        })
        .unwrap(),
    );
    let accept = loser_machine.local.request(
        &loser_machine.repo,
        "takeover_accept",
        vec![takeover.as_str().to_owned()],
        serde_json::to_value(TakeoverAccept {
            session: loser_session.clone(),
            claim: ClaimId::new(new_id()),
        })
        .unwrap(),
    );
    loser_machine.round().await;
    let Some(Settled::Accepted(accepted)) = loser_machine.local.outcome(accept).unwrap() else {
        panic!("the takeover is accepted")
    };
    assert_eq!(accepted["takeover"]["from_seq"], 1);
    assert_eq!(fake.holder(&item).map(|h| h.0), Some(loser_session.clone()));

    // The new machine opens the saved work as it was.
    let (team_seg, repo_seg) = loser_machine.segments();
    let opened = upload::download(&loser_machine.server, &team_seg, &repo_seg, &item)
        .await
        .unwrap()
        .expect("a checkpoint");
    assert_eq!(opened.files.len(), 1);
    assert_eq!(opened.files[0].bytes, bundle);
    assert_eq!(opened.facts["next"], "run the tests");

    // The old session wakes up: its writes are refused.
    let late_event = winner.event(winner_session, HookEvent::Prompt, None);
    winner.round().await;
    assert_eq!(
        refusal_code(winner.local.outcome(late_event).unwrap()),
        Some(rules::Code::SessionOver)
    );
    let late_upload = upload::upload(
        &winner.server,
        &team_seg,
        &repo_seg,
        &upload::Outgoing { seq: 2, ..saved },
    )
    .await
    .unwrap_err();
    let TransferError::Refused(body) = late_upload else {
        panic!("refused")
    };
    assert_eq!(body.error.code.known(), Some(rules::Code::SessionOver));
}
