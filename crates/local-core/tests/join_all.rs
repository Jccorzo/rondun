//! The socket's routes for where repositories live: moving many at once with one refusal among
//! them, the card "Work on it in <team>?", a repository's pending move and team copy in its
//! view, Leave refused while a move waits, and the machine setting for new repositories.

use api::requests::JoinAnswer;
use local_core::local::ApiCall;
use local_core::local_routes::LocalRoutes;
use local_core::stored::StoreLocal;
use rules::Millis;
use rules::actions::Surface;
use rules::moves::{MoveHistory, NewRepositoryStep};
use rules::people::Role;
use serde_json::{Value, json};
use std::sync::Arc;
use store::{RepositorySpec, Store, TeamCacheRow};

const T0: Millis = Millis(1_800_000_000_000);

fn now() -> Millis {
    T0
}

struct Setup {
    local: Arc<StoreLocal>,
    routes: LocalRoutes,
}

fn team(id: &str, name: &str, role: Role, is_personal: bool) -> TeamCacheRow {
    TeamCacheRow {
        id: id.into(),
        name: name.into(),
        role,
        is_personal,
        updated_at: T0,
        cloud: None,
    }
}

impl Setup {
    fn new() -> Setup {
        let mut store = Store::open_in_memory().unwrap();
        store
            .save_teams(
                &[
                    team("ws", "Ana", Role::Owner, true),
                    team("acme", "Acme", Role::Member, false),
                    team("other", "Other", Role::Owner, false),
                ],
                T0,
            )
            .unwrap();
        let local = Arc::new(StoreLocal::new(store, now));
        let routes = LocalRoutes {
            setup: Err("no settings files in this test".into()),
            facts: local.clone(),
            now,
        };
        Setup { local, routes }
    }

    /// A repository of this machine, placed already.
    fn here(&self, root_key: &str) -> String {
        self.local
            .try_with(|s, now| {
                let r = s
                    .ensure_repository(
                        &RepositorySpec {
                            root_key: root_key.into(),
                            name: root_key.into(),
                        },
                        now,
                    )
                    .unwrap();
                s.place_repository(&r.id, NewRepositoryStep::StayHere, None, None, now)
                    .unwrap();
                r.id
            })
            .unwrap()
    }

    /// A repository joined to `team` and answered.
    fn joined(&self, root_key: &str, team: &str) -> String {
        let id = self.here(root_key);
        self.local.with(|s, now| {
            let seq = s.start_join(&id, team, &[], now).unwrap();
            s.join_answered(
                seq,
                &JoinAnswer {
                    server_time: now.into(),
                    repository: api::RepositoryId::new(&id),
                    items: vec![],
                    skipped: vec![],
                },
                now,
            )
            .unwrap();
        });
        id
    }

    fn ask(&self, name: &str, params: &[&str], body: Option<Value>) -> (u16, Value) {
        let r = api::routes::route(name).unwrap();
        let path = api::routes::fill(r.path, params);
        let a = self
            .routes
            .answer(&ApiCall {
                method: r.method,
                path: &path,
                body: body.as_ref(),
                surface: Surface::App,
            })
            .expect("a local route");
        (a.status, a.body)
    }

    fn view(&self, id: &str) -> Value {
        let (status, body) = self.ask("local_repositories", &[], None);
        assert_eq!(status, 200, "{body}");
        body["repositories"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["repository"]["id"] == id)
            .cloned()
            .unwrap()
    }
}

#[test]
fn many_repositories_move_at_once_and_one_refusal_stops_no_other() {
    let s = Setup::new();
    let here = s.here("github:1");
    let in_workspace = s.joined("github:2", "ws");
    let in_acme = s.joined("github:3", "acme");
    let in_other = s.joined("github:4", "other");
    let has_copy = s.joined("github:5", "ws");
    // A move of it was refused before: Acme has it.
    s.local.with(|st, now| {
        st.start_move(
            "old",
            std::slice::from_ref(&has_copy),
            "acme",
            MoveHistory::FromNow,
            &[],
            now,
        )
        .unwrap();
        let mut body =
            api::ErrorBody::from_refusal(&rules::Refusal::new(rules::Code::WrongState), None);
        body.team_copy = Some(Box::new(api::views::TeamCopy {
            team: api::TeamId::new("acme"),
            team_name: "Acme".into(),
            repository: api::views::RepositoryRef {
                id: api::RepositoryId::new("acme-5"),
                name: "github:5".into(),
                home: rules::repository::Home::Team.into(),
                team: Some(api::TeamId::new("acme")),
            },
            root_key: "github:5".into(),
        }));
        st.move_refused("old", &body, now).unwrap();
    });
    let (status, body) = s.ask(
        "local_repositories_join_all",
        &[],
        Some(json!({
            "team": "acme",
            "repositories": [here, in_workspace, in_acme, in_other, has_copy],
            "history": "all",
        })),
    );
    assert_eq!(status, 200, "{body}");
    let outcomes: Vec<&str> = body["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["outcome"].as_str().unwrap())
        .collect();
    assert_eq!(
        outcomes,
        ["joining", "moving", "already_there", "refused", "refused"]
    );
    let results = body["results"].as_array().unwrap();
    assert_eq!(
        results[3]["refused"]["message"],
        "Only a repository in your own workspace can move to a team."
    );
    assert!(
        results[4]["refused"]["message"]
            .as_str()
            .unwrap()
            .starts_with("Acme has this repository already."),
        "{}",
        results[4]
    );
    assert_eq!(results[4]["team_copy"]["repository"]["id"], "acme-5");

    // The views say where each is going.
    assert_eq!(s.view(&here)["repository"]["home"], "joining");
    assert_eq!(s.view(&in_workspace)["moving_to"], "acme");
    assert_eq!(s.view(&has_copy)["team_copy"]["team"], "acme");
    assert_eq!(s.view(&has_copy)["refused"]["code"], "wrong_state");
    // Asked again: already on their way.
    let (_, again) = s.ask(
        "local_repositories_join_all",
        &[],
        Some(json!({"team": "acme", "repositories": [here, in_workspace]})),
    );
    assert_eq!(again["results"][0]["outcome"], "already_there");
    assert_eq!(again["results"][1]["outcome"], "already_there");
    // A repository whose move waits can't be made local only yet.
    let (status, body) = s.ask("local_repository_leave", &[&in_workspace], None);
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["error"]["message"], "Wait for the move to finish.");
}

/// A team whose cloud ended, as the cached teams say: refused before anything is kept, in words
/// that say it was not moved, for a join and for a move alike. Leave works once nothing waits.
#[test]
fn a_team_whose_cloud_ended_is_refused_before_anything_is_kept() {
    let s = Setup::new();
    s.local.with(|st, now| {
        let mut ended = team("acme", "Acme", Role::Member, false);
        ended.cloud = Some(api::views::CloudView {
            access: rules::people::CloudAccess::Ended.into(),
            trial_ends: None,
        });
        st.save_teams(&[team("ws", "Ana", Role::Owner, true), ended], now)
            .unwrap();
    });
    let here = s.here("github:1");
    let in_workspace = s.joined("github:2", "ws");
    let (status, body) = s.ask(
        "local_repositories_join_all",
        &[],
        Some(json!({"team": "acme", "repositories": [here, in_workspace]})),
    );
    assert_eq!(status, 200, "{body}");
    for r in body["results"].as_array().unwrap() {
        assert_eq!(r["outcome"], "refused", "{r}");
        assert_eq!(r["refused"]["code"], "cloud_ended", "{r}");
        assert_eq!(
            r["refused"]["message"],
            "The cloud trial ended for Acme. It was not moved; try again when the cloud is on."
        );
    }
    assert_eq!(s.view(&here)["repository"]["home"], "machine");
    assert!(s.view(&in_workspace).get("moving_to").is_none());
    assert!(
        s.local
            .with(|st, now| st.pending_moves(now))
            .unwrap()
            .is_empty()
    );
    let (status, body) = s.ask("local_repository_leave", &[&in_workspace], None);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["repository"]["home"], "machine");
}

#[test]
fn the_card_is_answered_once_either_way() {
    let s = Setup::new();
    let copy = |root_key: &str| api::views::TeamCopy {
        team: api::TeamId::new("acme"),
        team_name: "Acme".into(),
        repository: api::views::RepositoryRef {
            id: api::RepositoryId::new("acme-repo"),
            name: "shop".into(),
            home: rules::repository::Home::Team.into(),
            team: Some(api::TeamId::new("acme")),
        },
        root_key: root_key.into(),
    };
    let asked = |root_key: &str| {
        s.local
            .try_with(|st, now| {
                let r = st
                    .ensure_repository(
                        &RepositorySpec {
                            root_key: root_key.into(),
                            name: "shop".into(),
                        },
                        now,
                    )
                    .unwrap();
                st.place_repository(
                    &r.id,
                    NewRepositoryStep::AskTeam,
                    None,
                    Some(&copy(root_key)),
                    now,
                )
                .unwrap();
                r.id
            })
            .unwrap()
    };
    let kept = asked("github:7");
    assert_eq!(s.view(&kept)["team_copy"]["team_name"], "Acme");
    let (status, body) = s.ask(
        "local_repository_team_copy",
        &[&kept],
        Some(json!({"answer": "machine"})),
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["repository"]["home"], "machine");
    assert!(body.get("team_copy").is_none(), "{body}");

    let work = asked("github:8");
    let (status, body) = s.ask(
        "local_repository_team_copy",
        &[&work],
        Some(json!({"answer": "team", "team": "acme", "history": "all"})),
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["repository"]["home"], "joining");
    assert_eq!(body["team"], "acme");

    // The card can be put aside like the share offer.
    let mark = rules::attention::AsideSubject::Repository { team: "acme" }.mark();
    let (status, body) = s.ask(
        "local_card_aside",
        &[],
        Some(json!({"card": "team_has_it", "subject": work, "mark": mark})),
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["asides"][0]["card"], "team_has_it");
}

#[test]
fn where_new_repositories_go_is_a_machine_setting() {
    let s = Setup::new();
    let (status, settings) = s.ask("local_settings", &[], None);
    assert_eq!(status, 200);
    assert_eq!(settings["new_repositories"], "cloud");
    let (status, changed) = s.ask(
        "local_settings_change",
        &[],
        Some(json!({
            "seen_version": settings["version"],
            "continue_with": settings["continue_with"],
            "team_features": settings["team_features"],
            "share_counts": settings["share_counts"],
            "new_repositories": "machine",
        })),
    );
    assert_eq!(status, 200, "{changed}");
    assert_eq!(changed["new_repositories"], "machine");
}
