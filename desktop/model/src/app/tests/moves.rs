//! Repositories that go to the cloud and to a team: where new repositories go, the card of a
//! repository a team already has, the one list that moves many, the line of a move on its way,
//! the trial and a team's cloud that ended.

use super::*;
use crate::props::Action;
use crate::sessions::{CardProps, SessionsKey};
use crate::undo::UNDO_FOR;
use rules::attention::TeamCopyAnswer;
use rules::moves::{JoinAllOutcome, MoveHistory};
use rules::repository::Home;
use rules::settings::NewRepositories;
use serde_json::{Value, json};

const ACME: &str = "7ea40000-0000-4000-8000-000000000001";
const WORKSPACE: &str = "7ea40000-0000-4000-8000-0000000000a1";
const SHOP: &str = "0b8e3c3e-5d1a-4f2e-9b7a-1c2d3e4f5a60";
const NOTES: &str = "0b8e3c3e-5d1a-4f2e-9b7a-1c2d3e4f5a61";
const CARD: &str = "repo-team_has_it-0b8e3c3e-5d1a-4f2e-9b7a-1c2d3e4f5a60";

/// Ana, signed in: in Acme (paid) and her own workspace (a trial).
fn ana() -> api::local::AccountAnswer {
    api::local::AccountAnswer::SignedIn {
        server: "https://sync.example.com".into(),
        me: serde_json::from_value(testkit::example("me")).unwrap(),
    }
}

/// The core lists `repositories` (a `RepositoriesAnswer`).
fn list(m: &mut AppModel, repositories: Value) -> Vec<Out> {
    let mut out = Vec::new();
    m.read_repositories(&mut out, m.now);
    answer(m, &ask_for(&out, "/local/repositories"), repositories)
}

/// Ana signed in, with `shop` on this machine that Acme already has, and `notes` in her
/// workspace on its way to Acme.
fn signed_in() -> AppModel {
    let mut m = connected(&[("working", "w")]);
    account_read(&mut m, ana());
    list(&mut m, testkit::example("local.repositories_moving"));
    m
}

fn cards(m: &AppModel) -> Vec<CardProps> {
    m.now_props(m.now)
        .groups
        .into_iter()
        .flat_map(|g| g.cards)
        .collect()
}

fn card(m: &AppModel) -> Option<CardProps> {
    cards(m).into_iter().find(|c| c.id == CARD)
}

fn press(m: &mut AppModel, action: Action) -> Vec<Out> {
    let msg = action.msg(m.now, String::new).expect("a message");
    m.update(msg)
}

fn button(c: &CardProps, label: &str) -> Action {
    c.answers
        .iter()
        .chain(&c.aside)
        .find(|a| a.label == label)
        .unwrap_or_else(|| panic!("no {label} on {c:?}"))
        .action
        .clone()
}

fn refusal(message: &str) -> Value {
    let r = rules::Refusal::with_message(rules::refusal::Code::WrongState, message);
    serde_json::to_value(ErrorBody::from_refusal(&r, None)).unwrap()
}

fn refused(m: &mut AppModel, a: &Ask, body: Value) -> Vec<Out> {
    m.update(Msg::Answer {
        id: a.id,
        status: 409,
        body,
        now: m.now,
    })
}

// ---- Where new repositories go ----

#[test]
fn where_new_repositories_go_is_offered_and_saved_only_while_signed_in() {
    let mut m = connected(&[("working", "w")]);
    account_read(&mut m, api::local::AccountAnswer::SignedOut);
    assert_eq!(m.new_repositories_props(), None);
    assert!(
        asks(&m.update(Msg::SetNewRepositories {
            choice: NewRepositories::Machine,
            now: T0,
        }))
        .is_empty(),
        "signed out, the setting doesn't apply"
    );

    account_read(&mut m, ana());
    let p = m.new_repositories_props().expect("signed in");
    let shown: Vec<(&str, bool)> = p
        .choices
        .iter()
        .map(|c| (c.label.as_str(), c.selected))
        .collect();
    // The core kept none yet: the default, the cloud.
    assert_eq!(
        shown,
        [
            (NewRepositories::Cloud.label(), true),
            (NewRepositories::Machine.label(), false)
        ]
    );
    assert!(p.enabled);

    let out = press(&mut m, Action::SetNewRepositories("machine".into()));
    let a = ask_for(&out, "/local/settings");
    assert_eq!(a.method, Method::Put);
    let body = a.body.clone().unwrap();
    assert_eq!(body["new_repositories"], "machine");
    // The other settings are sent as they are.
    assert_eq!(body["continue_with"], "ask");
    assert!(!m.new_repositories_props().unwrap().enabled, "busy");
    let mut saved = testkit::example("local.settings");
    saved["new_repositories"] = "machine".into();
    answer(&mut m, &a, saved);
    let p = m.new_repositories_props().unwrap();
    assert!(p.enabled);
    assert!(p.choices.iter().any(|c| c.word == "machine" && c.selected));
}

#[test]
fn the_first_run_and_settings_show_where_new_repositories_go_once_signed_in() {
    let mut m = connected(&[("working", "w")]);
    account_read(&mut m, api::local::AccountAnswer::SignedOut);
    assert_eq!(m.onboarding_props(m.now).new_repositories, None);
    assert_eq!(m.settings_props(m.now).new_repositories, None);
    account_read(&mut m, ana());
    let first = m
        .onboarding_props(m.now)
        .new_repositories
        .expect("signed in");
    assert_eq!(Some(first), m.settings_props(m.now).new_repositories);
}

#[test]
fn another_setting_leaves_where_new_repositories_go_unchanged() {
    let mut m = connected(&[("working", "w")]);
    let out = m.update(Msg::SetContinueWith {
        choice: ContinueWith::Codex,
        now: T0,
    });
    let body = ask_for(&out, "/local/settings").body.unwrap();
    assert!(body.get("new_repositories").is_none(), "{body}");
}

#[test]
fn a_refused_setting_says_why() {
    let mut m = connected(&[("working", "w")]);
    account_read(&mut m, ana());
    let out = press(&mut m, Action::SetNewRepositories("machine".into()));
    refused(
        &mut m,
        &ask_for(&out, "/local/settings"),
        refusal("The settings changed."),
    );
    let p = m.new_repositories_props().unwrap();
    assert_eq!(p.failed.as_deref(), Some("The settings changed."));
    assert!(p.choices.iter().any(|c| c.word == "cloud" && c.selected));
}

// ---- The card of a repository a team already has ----

#[test]
fn a_repository_a_team_has_asks_once_where_to_work_on_it() {
    let m = signed_in();
    let c = card(&m).expect("the card");
    assert_eq!(c.title, rules::attention::team_copy_question("Acme"));
    assert_eq!(c.status, rules::attention::Card::TeamHasIt.label());
    assert_eq!(c.tone, crate::style::Tone::Warn);
    let labels: Vec<(&str, &str, bool)> = c
        .answers
        .iter()
        .map(|a| (a.label.as_str(), a.key.as_str(), a.primary))
        .collect();
    assert_eq!(
        labels,
        [
            ("Work on it in Acme", "1", true),
            (TeamCopyAnswer::Machine.label(), "2", false)
        ]
    );
    let aside = c.aside.expect("Not now");
    assert_eq!(aside.label, rules::attention::AsideWord::NotNow.label());
    assert_eq!(aside.key, "3");
    assert_eq!(c.icon.as_deref(), Some("repo"));
    // It needs the person.
    assert_eq!(m.now_props(m.now).groups[0].title, "Needs you");
}

#[test]
fn signed_out_or_answered_the_card_is_not_there() {
    let mut m = signed_in();
    let mut repos = testkit::example("local.repositories_moving");
    repos["repositories"][0]
        .as_object_mut()
        .unwrap()
        .remove("team_copy");
    list(&mut m, repos);
    assert!(card(&m).is_none());
}

#[test]
fn an_answer_is_held_for_the_undo_then_sent() {
    let mut m = signed_in();
    let c = card(&m).unwrap();
    let out = press(&mut m, button(&c, "Work on it in Acme"));
    assert!(asks(&out).is_empty(), "nothing is sent yet");
    assert!(card(&m).is_none(), "the card leaves at once");
    let line = m.undo_line_props(m.now).expect("the undo line");
    assert_eq!(line.text, "Work on it in Acme: shop");

    // Undo in time: nothing was sent, and the card is back.
    let out = m.update(Msg::Undo { now: m.now });
    assert!(asks(&out).is_empty());
    assert!(card(&m).is_some());

    // Again, and the time runs out: the answer goes.
    press(&mut m, button(&c, "Work on it in Acme"));
    let out = m.update(Msg::Tick {
        now: m.now + UNDO_FOR,
    });
    let a = ask_for(&out, &format!("/local/repositories/{SHOP}/team-copy"));
    assert_eq!(a.method, Method::Post);
    assert_eq!(
        a.body.clone().unwrap(),
        json!({"answer": "team", "team": ACME, "history": null})
    );
    assert!(card(&m).is_none(), "on its way");
    // The core's answer reads the repositories again; the card is gone with its question.
    let out = answer(&mut m, &a, json!({"server_time": T0.0, "view": {}}));
    let mut repos = testkit::example("local.repositories_moving");
    repos["repositories"][0]
        .as_object_mut()
        .unwrap()
        .remove("team_copy");
    answer(&mut m, &ask_for(&out, "/local/repositories"), repos);
    assert!(card(&m).is_none());
    assert!(m.team_copy_said(&RepositoryId::new(SHOP)).is_none());
}

#[test]
fn keep_on_this_machine_sends_no_team() {
    let mut m = signed_in();
    let c = card(&m).unwrap();
    press(&mut m, button(&c, TeamCopyAnswer::Machine.label()));
    assert_eq!(
        m.undo_line_props(m.now).unwrap().text,
        "Keep on this machine: shop"
    );
    let out = m.update(Msg::Tick {
        now: m.now + UNDO_FOR,
    });
    let a = ask_for(&out, "/team-copy");
    assert_eq!(
        a.body.unwrap(),
        json!({"answer": "machine", "team": null, "history": null})
    );
}

#[test]
fn a_refused_answer_shows_on_the_card_and_the_card_comes_back() {
    let mut m = signed_in();
    let c = card(&m).unwrap();
    press(&mut m, button(&c, "Work on it in Acme"));
    let out = m.update(Msg::Tick {
        now: m.now + UNDO_FOR,
    });
    let out = refused(
        &mut m,
        &ask_for(&out, "/team-copy"),
        refusal("Only an owner of Acme adds a repository."),
    );
    let c = card(&m).expect("back");
    assert_eq!(
        c.note.as_deref(),
        Some("Only an owner of Acme adds a repository.")
    );
    assert!(c.answers.iter().all(|a| a.enabled));
    // What the core has now is read again.
    ask_for(&out, "/local/repositories");
}

#[test]
fn the_number_keys_answer_and_put_the_card_aside() {
    let mut m = signed_in();
    m.update(Msg::SelectCard(CARD.into()));
    assert!(card(&m).unwrap().keys);
    let out = m.update(Msg::SessionsKey {
        key: SessionsKey::Number(2),
        typing: false,
        now: m.now,
    });
    // The selection moves on to the next session; nothing is answered yet.
    assert!(asks(&out).iter().all(|a| !a.path.ends_with("/team-copy")));
    assert!(matches!(
        m.undo.held(),
        Some(crate::undo::Held::TeamCopy {
            answer: TeamCopyAnswer::Machine,
            ..
        })
    ));
    m.update(Msg::Undo { now: m.now });
    m.update(Msg::SelectCard(CARD.into()));
    let out = m.update(Msg::SessionsKey {
        key: SessionsKey::Number(3),
        typing: false,
        now: m.now,
    });
    let a = ask_for(&out, "/local/cards/aside");
    let body = a.body.unwrap();
    assert_eq!(body["card"], "team_has_it");
    assert_eq!(body["subject"], SHOP);
    assert_eq!(
        body["mark"],
        rules::attention::AsideSubject::Repository { team: ACME }.mark()
    );
    assert!(card(&m).is_none(), "put aside");
    // Shown again with the cards put aside, with Bring back.
    m.update(Msg::ShowAside(true));
    let aside = m.now_props(m.now).aside.unwrap();
    assert_eq!(aside.cards[0].id, CARD);
}

#[test]
fn a_team_whose_cloud_ended_cant_take_it() {
    let mut m = connected(&[("working", "w")]);
    let api::local::AccountAnswer::SignedIn { server, mut me } = ana() else {
        unreachable!()
    };
    me.teams[0].cloud = Some(serde_json::from_value(testkit::example("cloud.ended")).unwrap());
    account_read(&mut m, api::local::AccountAnswer::SignedIn { server, me });
    list(&mut m, testkit::example("local.repositories_moving"));
    let c = card(&m).unwrap();
    assert!(!c.answers[0].enabled, "Work on it in Acme");
    assert!(c.answers[1].enabled, "Keep on this machine");
    assert_eq!(
        c.note,
        rules::people::may_use_cloud(rules::people::CloudAccess::Ended, Some("Acme"))
            .err()
            .map(|r| r.message)
    );
    let _ = WORKSPACE;
    let _ = NOTES;
}

// ---- The one list ----

/// `shop` only on this machine, `notes` in Ana's workspace, `site` in Acme already.
fn three_repositories() -> Value {
    let mut l = testkit::example("local.repositories_moving");
    let repos = l["repositories"].as_array_mut().unwrap();
    repos[0].as_object_mut().unwrap().remove("team_copy");
    repos[1].as_object_mut().unwrap().remove("moving_to");
    let mut site = repos[1].clone();
    site["repository"] = json!({"id": "0b8e3c3e-5d1a-4f2e-9b7a-1c2d3e4f5a62", "name": "site", "home": "team", "team": ACME});
    site["team"] = ACME.into();
    repos.push(site);
    l
}

fn with_three() -> AppModel {
    let mut m = signed_in();
    list(&mut m, three_repositories());
    m
}

fn one_list(m: &AppModel) -> crate::moves::MoveListProps {
    m.move_list_props(m.now).expect("the one list is open")
}

fn names(p: &crate::moves::MoveListProps) -> Vec<(&str, &str, bool)> {
    p.repos
        .iter()
        .map(|r| (r.name.as_str(), r.from.as_str(), r.ticked))
        .collect()
}

#[test]
fn the_one_list_has_every_repository_that_can_move_all_ticked() {
    let mut m = with_three();
    assert_eq!(
        m.move_button().as_deref(),
        Some(rules::moves::MOVE_TO_A_TEAM)
    );
    assert!(m.move_list_props(m.now).is_none());
    m.update(Msg::OpenMoveList);
    let p = one_list(&m);
    // A team first, the workspace last.
    let teams: Vec<(&str, bool)> = p
        .teams
        .iter()
        .map(|t| (t.name.as_str(), t.selected))
        .collect();
    assert_eq!(teams, [("Acme", true), ("Ana", false)]);
    // This machine's and the workspace's; not the one Acme has.
    assert_eq!(
        names(&p),
        [
            ("shop", Home::Machine.label(), true),
            ("notes", "Ana", true)
        ]
    );
    let history: Vec<(&str, bool)> = p
        .history
        .as_ref()
        .expect("asked for a team")
        .iter()
        .map(|h| (h.label.as_str(), h.selected))
        .collect();
    assert_eq!(
        history,
        [
            (MoveHistory::FromNow.label(), true),
            (MoveHistory::All.label(), false)
        ]
    );
    assert_eq!(p.button, "Move to Acme");
    assert!(p.can_send);

    // To her own workspace: only this machine's, and no question about the past.
    m.update(Msg::SetMoveTeam(TeamId::new(WORKSPACE)));
    let p = one_list(&m);
    assert_eq!(names(&p), [("shop", Home::Machine.label(), true)]);
    assert_eq!(p.history, None);
}

#[test]
fn the_move_is_held_for_the_undo_then_sent_once_for_all() {
    let mut m = with_three();
    m.update(Msg::OpenMoveList);
    m.update(Msg::SetMoveHistory(MoveHistory::All));
    m.update(Msg::ToggleMoveRepo(RepositoryId::new(SHOP)));
    assert!(!one_list(&m).repos[0].ticked);
    m.update(Msg::ToggleMoveRepo(RepositoryId::new(SHOP)));
    let out = press(&mut m, Action::HoldMove);
    assert!(asks(&out).is_empty(), "held");
    let p = one_list(&m);
    assert_eq!(
        p.undo.as_ref().map(|u| u.text.as_str()),
        Some("Moving to Acme")
    );
    assert!(!p.can_send);
    // Undo in time: nothing was sent, the list is as it was.
    let out = m.update(Msg::SessionsKey {
        key: SessionsKey::Undo,
        typing: false,
        now: m.now,
    });
    assert!(asks(&out).is_empty());
    assert!(one_list(&m).can_send);

    m.update(Msg::ToggleMoveRepo(RepositoryId::new(NOTES)));
    press(&mut m, Action::HoldMove);
    let out = m.update(Msg::Tick {
        now: m.now + UNDO_FOR,
    });
    let a = ask_for(&out, "/local/repositories/join-all");
    assert_eq!(
        a.body.clone().unwrap(),
        json!({"team": ACME, "repositories": [SHOP], "share_projects": true, "history": "all"})
    );
    assert!(one_list(&m).busy);

    // Each repository says what happened, in the contract's words.
    let mut refused = testkit::example("local.join_all")["results"][3].clone();
    refused["repository"] = NOTES.into();
    let out = answer(
        &mut m,
        &a,
        json!({"server_time": T0.0, "results": [
            {"repository": SHOP, "outcome": "joining"},
            refused,
        ]}),
    );
    ask_for(&out, "/local/repositories");
    let p = one_list(&m);
    assert!(p.answered);
    assert!(!p.can_send);
    let shown: Vec<(&str, Option<&str>)> = p
        .repos
        .iter()
        .map(|r| (r.name.as_str(), r.outcome.as_deref()))
        .collect();
    assert_eq!(
        shown,
        [
            ("shop", Some(JoinAllOutcome::Joining.label())),
            ("notes", Some(JoinAllOutcome::Refused.label()))
        ]
    );
    assert!(p.repos[1].refused.is_some());
    // The team has it already: switch to its copy, held like the card's answer.
    let switch = p.repos[1]
        .switch
        .clone()
        .expect("switch to the team's copy");
    assert_eq!(switch.label, "Work on it in Acme");
    press(&mut m, switch.action);
    assert!(matches!(
        m.undo.held(),
        Some(crate::undo::Held::TeamCopy { team: Some(t), .. }) if t.as_str() == ACME
    ));
}

#[test]
fn a_move_to_the_own_workspace_carries_everything_without_asking() {
    let mut m = with_three();
    m.update(Msg::OpenMoveList);
    m.update(Msg::SetMoveTeam(TeamId::new(WORKSPACE)));
    press(&mut m, Action::HoldMove);
    assert_eq!(
        m.undo_line_props(m.now).map(|u| u.text),
        Some("Moving to Ana".into())
    );
    let out = m.update(Msg::Tick {
        now: m.now + UNDO_FOR,
    });
    let a = ask_for(&out, "/join-all");
    assert_eq!(a.body.unwrap()["history"], Value::Null);
}

#[test]
fn a_move_the_core_refuses_whole_says_why() {
    let mut m = with_three();
    m.update(Msg::OpenMoveList);
    press(&mut m, Action::HoldMove);
    let out = m.update(Msg::Tick {
        now: m.now + UNDO_FOR,
    });
    refused(
        &mut m,
        &ask_for(&out, "/join-all"),
        refusal("Sign in first."),
    );
    let p = one_list(&m);
    assert_eq!(p.failed.as_deref(), Some("Sign in first."));
    assert!(!p.busy);
}

#[test]
fn a_team_whose_cloud_ended_is_not_a_place_to_move_to() {
    let mut m = connected(&[("working", "w")]);
    let api::local::AccountAnswer::SignedIn { server, mut me } = ana() else {
        unreachable!()
    };
    me.teams[0].cloud = Some(serde_json::from_value(testkit::example("cloud.ended")).unwrap());
    account_read(&mut m, api::local::AccountAnswer::SignedIn { server, me });
    list(&mut m, three_repositories());
    m.update(Msg::OpenMoveList);
    let p = one_list(&m);
    assert!(!p.teams[0].enabled);
    assert!(p.teams[0].reason.is_some());
    assert!(!p.can_send);
    assert!(asks(&press(&mut m, Action::HoldMove)).is_empty());
    assert!(m.undo.held().is_none());
}

#[test]
fn signed_out_nothing_offers_to_move() {
    let mut m = with_three();
    account_read(&mut m, api::local::AccountAnswer::SignedOut);
    assert_eq!(m.move_button(), None);
    m.update(Msg::OpenMoveList);
    assert!(one_list(&m).repos.is_empty());
}

// ---- A move on its way ----

fn settings_repo(m: &AppModel, id: &str) -> crate::props::SettingsRepoItemProps {
    m.settings_props(m.now)
        .repos
        .into_iter()
        .find(|r| r.id == id)
        .unwrap_or_else(|| panic!("no {id} in Settings"))
}

#[test]
fn a_repository_on_its_way_says_where_it_is_moving() {
    let m = signed_in();
    assert_eq!(
        settings_repo(&m, NOTES).moving.as_deref(),
        Some(rules::moves::moving_line("Acme").as_str())
    );
    assert_eq!(settings_repo(&m, SHOP).moving, None);
}

#[test]
fn a_refused_move_says_why_and_no_longer_says_moving() {
    let mut m = connected(&[("working", "w")]);
    account_read(&mut m, ana());
    let mut l = testkit::example("local.repositories_moving");
    let notes = &mut l["repositories"][1];
    notes.as_object_mut().unwrap().remove("moving_to");
    notes["refused"] = refusal("Acme takes no new repositories.")["error"].clone();
    list(&mut m, l);
    let r = settings_repo(&m, NOTES);
    assert_eq!(r.moving, None);
    assert_eq!(
        r.refused.as_deref(),
        Some(rules::repository::refused_line("Acme takes no new repositories.").as_str())
    );
}

#[test]
fn leave_shows_the_cores_refusal_while_a_move_waits() {
    let mut m = signed_in();
    let out = m.update(Msg::LeaveRepoTeam {
        repo: RepositoryId::new(NOTES.to_owned()),
        now: m.now,
    });
    let a = ask_for(&out, "/leave");
    let wait = rules::repository::may_leave(true).unwrap_err().message;
    refused(&mut m, &a, refusal(&wait));
    assert_eq!(m.settings_props(m.now).repo_manage_error, Some(wait));
    // Still on its way.
    assert!(settings_repo(&m, NOTES).moving.is_some());
}

#[test]
fn a_project_shows_the_move_of_its_repository() {
    let m = signed_in();
    let mut d = crate::files::ProjectRepoProps {
        id: NOTES.into(),
        name: "notes".into(),
        is_git: true,
        home_label: String::new(),
        mode_tag: String::new(),
        remote: None,
        checkouts: Vec::new(),
        cloud_agents: Vec::new(),
        has_local_checkout: true,
        team_id: None,
        can_unlink: false,
        cloud_keys_url: None,
        refused: None,
        moving: None,
        cloud_ended: None,
    };
    m.fill_move_lines(&mut d);
    assert_eq!(d.moving, Some(rules::moves::moving_line("Acme")));
}

#[test]
fn a_teams_repository_says_its_cloud_ended() {
    let mut m = connected(&[("working", "w")]);
    let api::local::AccountAnswer::SignedIn { server, mut me } = ana() else {
        unreachable!()
    };
    me.teams[0].cloud = Some(serde_json::from_value(testkit::example("cloud.ended")).unwrap());
    account_read(&mut m, api::local::AccountAnswer::SignedIn { server, me });
    list(&mut m, three_repositories());
    let site = settings_repo(&m, "0b8e3c3e-5d1a-4f2e-9b7a-1c2d3e4f5a62");
    assert_eq!(
        site.cloud_ended,
        rules::people::may_use_cloud(rules::people::CloudAccess::Ended, Some("Acme"))
            .err()
            .map(|r| r.message)
    );
    assert_eq!(settings_repo(&m, SHOP).cloud_ended, None);
}

// ---- The trial ----

/// Ana signed in, her own workspace in `access` with the trial ending at `ends`.
fn with_cloud(access: rules::people::CloudAccess, ends: Option<Millis>) -> AppModel {
    let mut m = connected(&[("working", "w")]);
    let api::local::AccountAnswer::SignedIn { server, mut me } = ana() else {
        unreachable!()
    };
    me.cloud = Some(
        rules::people::Cloud {
            access,
            trial_ends: ends,
        }
        .into(),
    );
    account_read(&mut m, api::local::AccountAnswer::SignedIn { server, me });
    m
}

fn trial(m: &AppModel) -> (Option<String>, bool) {
    let a = m.settings_props(m.now).account;
    assert_eq!(
        a,
        m.onboarding_props(m.now).account,
        "the same line at first run"
    );
    (a.trial, a.trial_ended)
}

#[test]
fn the_account_says_how_many_days_of_the_trial_are_left() {
    use rules::people::CloudAccess;
    let m = with_cloud(CloudAccess::Trial, Some(T0 + Millis(Millis::DAY.0 * 12)));
    assert_eq!(
        trial(&m),
        (
            Some(rules::words::fill(
                rules::people::TRIAL_DAYS_LEFT,
                &[("days", "12")]
            )),
            false
        )
    );
    let m = with_cloud(CloudAccess::Trial, Some(T0 + Millis(3_600_000)));
    assert_eq!(
        trial(&m),
        (Some(rules::people::TRIAL_LAST_DAY.to_owned()), false)
    );
}

#[test]
fn the_account_says_when_the_trial_ended() {
    use rules::people::CloudAccess;
    let m = with_cloud(CloudAccess::Ended, Some(T0 - Millis(1)));
    assert_eq!(
        trial(&m),
        (Some(rules::people::TRIAL_ENDED.to_owned()), true)
    );
}

#[test]
fn paid_or_signed_out_the_account_has_no_trial_line() {
    use rules::people::CloudAccess;
    let mut m = with_cloud(CloudAccess::Paid, None);
    assert_eq!(trial(&m), (None, false));
    account_read(&mut m, api::local::AccountAnswer::SignedOut);
    assert_eq!(trial(&m), (None, false));
}

// ---- The first run's workspace ----

fn first_run(m: &mut AppModel) {
    m.screen = crate::app::Screen::Welcome;
    m.update(Msg::SetOnboardingStep {
        step: crate::app::OnboardingStep::LinkRepo,
        now: m.now,
    });
}

fn first_run_team(m: &AppModel) -> Option<String> {
    m.onboarding_props(m.now).add_repo.selected_team
}

/// Sets where new repositories go and the core keeps it.
fn set_new_repositories(m: &mut AppModel, choice: &str) {
    let out = press(m, Action::SetNewRepositories(choice.into()));
    let a = ask_for(&out, "/local/settings");
    let mut saved = testkit::example("local.settings");
    saved["new_repositories"] = choice.into();
    answer(m, &a, saved);
}

#[test]
fn the_first_run_links_to_the_own_workspace_when_new_repositories_go_to_the_cloud() {
    let mut m = connected(&[("working", "w")]);
    account_read(&mut m, ana());
    first_run(&mut m);
    assert_eq!(first_run_team(&m).as_deref(), Some(WORKSPACE));
}

#[test]
fn signed_out_or_this_machine_only_the_first_run_starts_on_local_only() {
    let mut m = connected(&[("working", "w")]);
    account_read(&mut m, api::local::AccountAnswer::SignedOut);
    first_run(&mut m);
    assert_eq!(first_run_team(&m), None);

    let mut m = connected(&[("working", "w")]);
    account_read(&mut m, ana());
    set_new_repositories(&mut m, "machine");
    first_run(&mut m);
    assert_eq!(first_run_team(&m), None);
}

#[test]
fn the_first_runs_workspace_follows_the_setting_until_the_person_picks_one() {
    let mut m = connected(&[("working", "w")]);
    account_read(&mut m, ana());
    first_run(&mut m);
    assert_eq!(first_run_team(&m).as_deref(), Some(WORKSPACE));
    set_new_repositories(&mut m, "machine");
    assert_eq!(first_run_team(&m), None);
    set_new_repositories(&mut m, "cloud");
    assert_eq!(first_run_team(&m).as_deref(), Some(WORKSPACE));

    // Picked by hand: the setting no longer moves it.
    m.update(Msg::SetAddRepoTeam(Some(api::TeamId::new(ACME))));
    set_new_repositories(&mut m, "machine");
    assert_eq!(first_run_team(&m).as_deref(), Some(ACME));
    m.update(Msg::SetAddRepoTeam(None));
    set_new_repositories(&mut m, "cloud");
    assert_eq!(first_run_team(&m), None, "Local only, picked by hand");
}

#[test]
fn settings_offers_no_share_with_a_team_whose_cloud_ended() {
    let shared = |m: &AppModel| -> Vec<String> {
        m.settings_props(m.now)
            .available_teams
            .into_iter()
            .map(|(_, name)| name)
            .collect()
    };
    let m = with_three();
    assert_eq!(shared(&m), ["Acme", "Ana"]);

    let mut m = connected(&[("working", "w")]);
    let api::local::AccountAnswer::SignedIn { server, mut me } = ana() else {
        unreachable!()
    };
    me.teams[0].cloud = Some(serde_json::from_value(testkit::example("cloud.ended")).unwrap());
    account_read(&mut m, api::local::AccountAnswer::SignedIn { server, me });
    list(&mut m, three_repositories());
    assert_eq!(shared(&m), ["Ana"]);
}
