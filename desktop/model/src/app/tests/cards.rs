//! Answering cards on Sessions: putting a card aside and bringing it back, the counts that
//! follow, a card that comes back by itself, the number keys and the arrows, the selection on a
//! project file's card, and the one undo.

use super::*;
use crate::now::Filter;
use crate::props::{Action, NowProps};
use crate::sessions::{CardProps, SessionsKey};
use crate::undo::UNDO_FOR;
use serde_json::{Value, json};

const OFFER: &str = "file-share_offer-9a0e0000-0000-4000-8000-000000000001";

fn now(m: &AppModel) -> NowProps {
    m.now_props(m.now)
}

fn cards(m: &AppModel) -> Vec<CardProps> {
    now(m).groups.into_iter().flat_map(|g| g.cards).collect()
}

fn card(m: &AppModel, id: &str) -> Option<CardProps> {
    cards(m).into_iter().find(|c| c.id == id)
}

/// Presses a button as a click would.
fn press(m: &mut AppModel, action: Action) -> Vec<Out> {
    let msg = action.msg(m.now, String::new).expect("a message");
    m.update(msg)
}

fn key(m: &mut AppModel, key: SessionsKey) -> Vec<Out> {
    m.update(Msg::SessionsKey {
        key,
        typing: false,
        now: m.now,
    })
}

fn tick(m: &mut AppModel, at: Millis) -> Vec<Out> {
    m.update(Msg::Tick { now: at })
}

fn pill(m: &AppModel, label: &str) -> u32 {
    now(m)
        .pills
        .iter()
        .find(|p| p.label == label)
        .map_or(0, |p| p.count)
}

/// The core's list of cards put aside, as both routes answer.
fn listed(asides: Value) -> Value {
    json!({"server_time": T0.0, "asides": asides})
}

/// [`connected`], with project `shop` only on this machine and the core's offer to share it
/// with Acme.
fn with_offer(words: &[(&str, &str)]) -> AppModel {
    let mut m = connected(words);
    let mut p = testkit::example("local.project.share_offer");
    p.as_object_mut().unwrap().remove("server_time");
    p["counts"] = json!({"files": 3, "pending": 0, "held_back": 0, "conflicts": 0, "refused": 0, "incoming": 0});
    let out = m.update(Msg::FilesChanged {
        project: api::ProjectId::new("any"),
        now: T0,
    });
    let out = answer(
        &mut m,
        &ask_for(&out, "/local/projects"),
        json!({"server_time": T0.0, "projects": [p]}),
    );
    for a in asks(&out) {
        let mut l = testkit::example("local.project_files");
        l["files"] = json!([]);
        answer(&mut m, &a, l);
    }
    assert!(card(&m, OFFER).is_some(), "an offer: {:?}", cards(&m));
    m
}

#[test]
fn the_menu_pins_the_project_files_its_number_counts() {
    // The offer is answered on Sessions; the menu's number counts it.
    let m = with_offer(&[("working", "w")]);
    let menu = m.menu(m.now);
    assert_eq!(menu.badge, 1);
    assert_eq!(menu.rows[0].text, "1 project file needs you");
    assert_eq!(menu.rows[1].section, crate::menu::MenuSection::Attention);
    assert_eq!(menu.rows[1].action, crate::menu::MenuAction::OpenNow);
}

#[test]
fn a_card_put_aside_leaves_the_menu_too() {
    let mut m = connected(&[("waiting", "y")]);
    let sessions = |m: &AppModel| {
        m.menu(m.now)
            .rows
            .iter()
            .filter(|r| r.context.is_some())
            .count()
    };
    assert_eq!(sessions(&m), 1);
    let clear = card(&m, "y").unwrap().aside.expect("Clear");
    press(&mut m, clear.action);
    assert_eq!(sessions(&m), 0);
}

#[test]
fn a_card_put_aside_leaves_the_list_and_every_count_and_comes_back() {
    let mut m = connected(&[("waiting", "y"), ("working", "w")]);
    assert_eq!(pill(&m, "Your turn"), 1);
    let c = card(&m, "y").unwrap();
    let clear = c.aside.expect("Clear");
    assert_eq!(clear.label, "Clear");
    // Numbered after the answers.
    assert_eq!(clear.key, (c.answers.len() + 1).to_string());
    let out = press(&mut m, clear.action);
    let ask = ask_for(&out, "/v0/local/cards/aside");
    let body = ask.body.clone().unwrap();
    assert_eq!(body["card"], "your_turn");
    assert_eq!(body["subject"], "y");
    assert_eq!(body["mark"], "session:waiting:1797163080000");
    // At once, before the core answers.
    assert!(card(&m, "y").is_none());
    assert_eq!(pill(&m, "Your turn"), 0);
    assert_eq!(pill(&m, "All"), 1);
    assert_eq!(now(&m).summary, "1 working");
    let aside = now(&m).aside.expect("the line at the end");
    assert_eq!(
        (aside.text.as_str(), aside.toggle.as_str()),
        ("1 put aside", "Show")
    );
    assert!(aside.cards.is_empty());
    // The undo line says what happened.
    let undo = now(&m).undo.expect("the undo line");
    assert_eq!(undo.text, format!("Put aside: {}", c.title));
    assert_eq!(undo.button.expect("a button").label, "Undo");

    // The core's answer keeps it aside.
    let row = json!({"card": "your_turn", "subject": "y", "mark": body["mark"], "at": T0.0});
    answer(&mut m, &ask, listed(json!([row])));
    assert!(card(&m, "y").is_none());
    // An older read of the summary, asked before, doesn't bring it back.
    m.listed_asides(1, &[]);
    assert!(card(&m, "y").is_none());

    // Show, then Bring back.
    m.update(Msg::ShowAside(true));
    let aside = now(&m).aside.unwrap();
    assert_eq!(aside.toggle, "Hide");
    assert_eq!(aside.cards.len(), 1);
    let back = aside.cards[0].aside.clone().expect("Bring back");
    assert_eq!(back.label, "Bring back");
    let out = press(&mut m, back.action);
    let ask = ask_for(&out, "/v0/local/cards/back");
    assert_eq!(ask.body, Some(json!({"card": "your_turn", "subject": "y"})));
    assert!(card(&m, "y").is_some());
    assert_eq!(pill(&m, "Your turn"), 1);
    answer(&mut m, &ask, listed(json!([])));
    assert!(card(&m, "y").is_some());
    assert!(now(&m).aside.is_none());
}

#[test]
fn a_plan_put_aside_leaves_the_number_beside_sessions() {
    let mut m = connected(&[("working", "w")]);
    let list = json!({"server_time": T0.0, "plans": [{
        "project": {"id": "p1", "name": "shop"},
        "file": "f1",
        "path": "personal/plans/checkout.md",
        "title": "Checkout",
        "visibility": "personal",
        "approved": false,
        "summary": {"done": 1, "in_progress": 1, "pending": 2, "dropped": 0, "current_step": null},
        "session": "w",
        "agents": ["claude-code"],
        "changed_at": T0.0,
    }]});
    m.plans =
        Load::Idle
            .request(1, T0)
            .answer(1, Ok(serde_json::from_value(list).expect("plans")), T0);
    assert_eq!(m.shell_props().needs_you, 1);
    let not_now = card(&m, "w").unwrap().aside.expect("Not now");
    assert_eq!(not_now.label, "Not now");
    let out = press(&mut m, not_now.action);
    let body = ask_for(&out, "/cards/aside").body.unwrap();
    assert_eq!(body["card"], "plan_to_approve");
    assert_eq!(body["mark"], format!("file:f1:{}", T0.0));
    assert_eq!(m.shell_props().needs_you, 0);
    assert_eq!(m.needs_you_parts(), (0, 0));
    // The session is still in Agents now.
    assert!(
        m.shell_props()
            .agents
            .people
            .iter()
            .flat_map(|p| &p.lines)
            .any(|l| l.session == "w")
    );
}

#[test]
fn a_card_comes_back_when_its_session_moves_or_its_time_passes() {
    let mut m = connected(&[("waiting", "y")]);
    // The core lists it aside, as it was, until a minute from now.
    let mark = "session:waiting:1797163080000";
    let out = m.update(Msg::Tick {
        now: T0 + Millis(6_000),
    });
    let ask = ask_for(&out, "/local/sessions/summary");
    answer(
        &mut m,
        &ask,
        json!({"server_time": T0.0, "sessions": [], "asides": [
            {"card": "your_turn", "subject": "y", "mark": mark, "until": T0.0 + 60_000, "at": T0.0}
        ]}),
    );
    assert!(card(&m, "y").is_none());
    tick(&mut m, T0 + Millis(59_999));
    assert!(card(&m, "y").is_none());
    // Its time is over.
    tick(&mut m, T0 + Millis(60_000));
    assert!(card(&m, "y").is_some());

    // Aside with no time: back when the session has a new event.
    let mut m = connected(&[("waiting", "y")]);
    let clear = card(&m, "y").unwrap().aside.unwrap();
    press(&mut m, clear.action);
    assert!(card(&m, "y").is_none());
    let repo = m.boards.keys().next().unwrap().clone();
    let out = m.update(Msg::Event {
        repository: repo,
        kind: FeedKind::Session.into(),
        entity: "y".into(),
        now: T0,
    });
    let mut b = board_with(&[("waiting", "y")]);
    b["sessions"][0]["last_event_at"] = (T0.0 - 1_000).into();
    answer(&mut m, &ask_for(&out, "/board"), b);
    assert!(card(&m, "y").is_some(), "{:?}", cards(&m));
    assert!(now(&m).aside.is_none());
}

#[test]
fn number_keys_press_the_selected_cards_buttons() {
    let mut m = connected(&[("stopped", "s"), ("waiting", "y")]);
    // The first card is selected and draws its keys; the others don't.
    let s = card(&m, "s").unwrap();
    assert!(s.selected && s.keys);
    assert!(!card(&m, "y").unwrap().keys);
    // A key the card has no button for does nothing.
    assert!(key(&mut m, SessionsKey::Number(9)).is_empty());
    // Down to the your-turn card: 2 is its Clear.
    key(&mut m, SessionsKey::Down);
    assert!(card(&m, "y").unwrap().keys);
    let out = key(&mut m, SessionsKey::Number(2));
    ask_for(&out, "/cards/aside");
    assert!(card(&m, "y").is_none());
    // Cmd+Z undoes it.
    let out = key(&mut m, SessionsKey::Undo);
    ask_for(&out, "/cards/back");
    assert!(card(&m, "y").is_some());
    // Up, then 1: the stopped card's first answer opens its hand over.
    key(&mut m, SessionsKey::Up);
    key(&mut m, SessionsKey::Up);
    assert!(card(&m, "s").unwrap().selected);
    key(&mut m, SessionsKey::Number(1));
    assert!(
        matches!(&m.screen, Screen::Work(w) if w.session.as_str() == "s"),
        "{:?}",
        m.screen
    );
}

#[test]
fn enter_opens_the_selected_session() {
    let mut m = connected(&[("working", "w"), ("waiting", "y")]);
    key(&mut m, SessionsKey::Down);
    key(&mut m, SessionsKey::Enter);
    assert!(matches!(&m.screen, Screen::Work(w) if w.session.as_str() == "w"));
}

#[test]
fn no_key_while_typing_in_a_dialog_or_on_another_screen() {
    let mut m = connected(&[("stopped", "s"), ("waiting", "y")]);
    let before = m.clone();
    for k in [
        SessionsKey::Number(1),
        SessionsKey::Down,
        SessionsKey::Enter,
        SessionsKey::Undo,
    ] {
        let out = m.update(Msg::SessionsKey {
            key: k,
            typing: true,
            now: T0,
        });
        assert!(out.is_empty());
    }
    assert_eq!(m, before);
    m.update(Msg::OpenNewPlan {
        project: None,
        title: None,
        now: T0,
    });
    assert!(m.new_plan.open);
    let dialog = m.clone();
    key(&mut m, SessionsKey::Number(1));
    key(&mut m, SessionsKey::Down);
    assert_eq!(m, dialog);
    m.update(Msg::CloseNewPlan);
    m.update(Msg::Show {
        section: Section::Plans,
        now: T0,
    });
    let elsewhere = m.clone();
    key(&mut m, SessionsKey::Number(1));
    key(&mut m, SessionsKey::Enter);
    assert_eq!(m, elsewhere);
}

#[test]
fn the_selection_can_sit_on_a_project_files_card() {
    let mut m = with_offer(&[("stopped", "s"), ("working", "w")]);
    assert!(
        now(&m).selected.is_some(),
        "a session shows beside the list"
    );
    // The offer comes after the stopped session.
    key(&mut m, SessionsKey::Down);
    assert_eq!(m.selected_file.as_deref(), Some(OFFER));
    let offer = card(&m, OFFER).unwrap();
    assert!(offer.selected && offer.keys);
    assert!(!card(&m, "s").unwrap().selected);
    assert!(now(&m).selected.is_none(), "no session beside the list");
    // Its keys: 1 Share with Acme, 2 Open the project, 3 Not now.
    let labels: Vec<(String, String)> = offer
        .answers
        .iter()
        .chain(offer.aside.iter())
        .map(|a| (a.key.clone(), a.label.clone()))
        .collect();
    assert_eq!(
        labels,
        [
            ("1".into(), "Share with Acme".into()),
            ("2".into(), "Open the project".into()),
            ("3".into(), "Not now".into())
        ]
    );
    // Down goes on to the row, back up to the card, and a click selects it too.
    key(&mut m, SessionsKey::Down);
    assert_eq!(now(&m).selected.unwrap().session, "w");
    assert!(m.selected_file.is_none());
    m.update(Msg::SelectCard(OFFER.into()));
    assert_eq!(m.selected_file.as_deref(), Some(OFFER));
    // Enter opens the project.
    key(&mut m, SessionsKey::Enter);
    assert_eq!(m.screen, Screen::Section(Section::Files));
}

#[test]
fn a_held_share_is_sent_only_when_the_time_is_over() {
    let mut m = with_offer(&[("working", "w")]);
    let share = card(&m, OFFER).unwrap().answers[0].clone();
    assert!(matches!(share.action, Action::HoldShare(..)));
    let out = press(&mut m, share.action);
    assert!(asks(&out).is_empty(), "nothing is sent yet: {out:?}");
    // The card leaves at once, and the line says what will happen.
    assert!(card(&m, OFFER).is_none());
    assert_eq!(pill(&m, "Needs you"), 0);
    assert_eq!(now(&m).undo.unwrap().text, "Sharing shop with Acme");
    let out = tick(&mut m, T0 + UNDO_FOR - Millis(1));
    assert!(asks(&out).iter().all(|a| !a.path.ends_with("/share")));
    let out = tick(&mut m, T0 + UNDO_FOR);
    let ask = ask_for(&out, "/share");
    assert_eq!(
        ask.body,
        Some(json!({"team": "7ea30000-0000-4000-8000-000000000001"}))
    );
    // Sent: the line is gone and the card stays out while it is on its way.
    assert!(now(&m).undo.is_none());
    assert!(card(&m, OFFER).is_none());
    // Undo now changes nothing.
    assert!(m.update(Msg::Undo { now: m.now }).is_empty());
}

#[test]
fn a_held_share_undone_sends_nothing_and_the_card_is_back() {
    let mut m = with_offer(&[("working", "w")]);
    let share = card(&m, OFFER).unwrap().answers[0].clone();
    press(&mut m, share.action);
    let out = m.update(Msg::Undo {
        now: T0 + Millis(2_000),
    });
    assert!(asks(&out).is_empty());
    assert!(card(&m, OFFER).is_some());
    assert!(now(&m).undo.is_none());
    let out = tick(&mut m, T0 + UNDO_FOR + Millis(1_000));
    assert!(asks(&out).iter().all(|a| !a.path.ends_with("/share")));
}

#[test]
fn a_second_answer_finishes_the_first() {
    let mut m = with_offer(&[("waiting", "y")]);
    let share = card(&m, OFFER).unwrap().answers[0].clone();
    press(&mut m, share.action);
    let y = card(&m, "y").unwrap();
    let out = press(&mut m, y.aside.unwrap().action);
    // The share is sent now, with the aside.
    ask_for(&out, "/share");
    ask_for(&out, "/cards/aside");
    assert_eq!(
        now(&m).undo.unwrap().text,
        format!("Put aside: {}", y.title)
    );
    // Undo takes back only the last one.
    let out = m.update(Msg::Undo { now: T0 });
    ask_for(&out, "/cards/back");
    assert!(asks(&out).iter().all(|a| !a.path.ends_with("/share")));
}

#[test]
fn a_stopped_card_and_a_pill_keep_their_counts_and_buttons() {
    let mut m = connected(&[("stopped", "s"), ("waiting", "y")]);
    // A stopped session of one's own can't be put aside.
    assert!(card(&m, "s").unwrap().aside.is_none());
    m.update(Msg::SetSessionsFilter(Filter::YourTurn));
    let clear = card(&m, "y").unwrap().aside.unwrap();
    press(&mut m, clear.action);
    assert_eq!(pill(&m, "Your turn"), 0);
    assert_eq!(pill(&m, "Needs you"), 1);
}

/// [`connected`], with the stopped session `s` knowing when its usage limit resets.
fn limited(resets_at: Millis) -> AppModel {
    let mut m = connected(&[("stopped", "s")]);
    let repo = m.boards.keys().next().unwrap().clone();
    let out = m.update(Msg::Event {
        repository: repo,
        kind: FeedKind::Session.into(),
        entity: "s".into(),
        now: T0,
    });
    let mut b = board_with(&[("stopped", "s")]);
    b["sessions"][0]["limit_resets_at"] = resets_at.0.into();
    answer(&mut m, &ask_for(&out, "/board"), b);
    m
}

#[test]
fn the_original_provider_can_continue_after_the_usage_limit_resets() {
    let at = T0 + Millis::hours(1);
    let mut m = limited(at);
    let original = |m: &AppModel| {
        card(m, "s")
            .unwrap()
            .answers
            .into_iter()
            .find(|a| a.agent_word.as_deref() == Some("claude-code"))
    };
    assert!(original(&m).is_none());
    tick(&mut m, at);
    let action = original(&m).expect("original provider at reset").action;
    let out = press(&mut m, action);
    let request = ask_for(&out, "/local/continue/start");
    assert_eq!(request.body.as_ref().unwrap()["with"], "claude-code");
    let Screen::Work(w) = &m.screen else {
        panic!("work")
    };
    assert!(
        m.work_props(w, at)
            .cont
            .tools
            .iter()
            .any(|t| t.word == "claude-code" && t.enabled)
    );
    assert!(m.work_props(w, at).cont.resume);
    let out = answer(
        &mut m,
        &request,
        json!({"launch":"launch-1","folder":"/repo","script":"/run/resume.sh"}),
    );
    assert!(
        out.iter().any(
            |o| matches!(o, Out::OpenTerminal { command, .. } if command.contains("resume.sh"))
        )
    );
    m.update(Msg::TerminalOpened);
    answer(
        &mut m,
        &ask_for(&out, "/board"),
        board_with(&[("working", "s")]),
    );
    let Screen::Work(w) = &m.screen else {
        panic!("work")
    };
    assert_eq!(
        m.work_props(w, at).cont.phase,
        crate::props::ContinuePhase::Continued
    );
}

#[test]
fn a_stopped_card_says_when_its_limit_resets_and_may_wait_until_then() {
    // T0 is 12:00 UTC; the limit resets at 18:00.
    let at = T0 + Millis::hours(6);
    let mut m = limited(at);
    let c = card(&m, "s").expect("the stopped card");
    assert_eq!(c.reset.as_deref(), Some("The limit resets at 18:00."));
    let wait = c.aside.expect("Wait until");
    assert_eq!(wait.label, "Wait until 18:00");
    assert_eq!(wait.key, (c.answers.len() + 1).to_string());
    let out = press(&mut m, wait.action);
    let ask = ask_for(&out, "/v0/local/cards/aside");
    let body = ask.body.clone().unwrap();
    assert_eq!(body["card"], "stopped");
    assert_eq!(body["subject"], "s");
    assert_eq!(body["until"], at.0);
    assert!(card(&m, "s").is_none());
    let undo = now(&m).undo.expect("the undo line");
    assert_eq!(undo.text, format!("Put aside: {}", c.title));
    let row =
        json!({"card": "stopped", "subject": "s", "mark": body["mark"], "until": at.0, "at": T0.0});
    answer(&mut m, &ask, listed(json!([row])));
    assert!(card(&m, "s").is_none());

    // Nothing is said before the time.
    let out = tick(&mut m, at - Millis(1));
    assert!(card(&m, "s").is_none());
    assert!(!out.iter().any(|o| matches!(o, Out::Notify { .. })));
    // The time has come: the card is back, with its usual answers, and one notification.
    let out = tick(&mut m, at + Millis(1_000));
    let c = card(&m, "s").expect("back");
    assert_eq!(c.reset.as_deref(), Some("The limit has reset."));
    assert!(c.aside.is_none());
    assert!(!c.answers.is_empty());
    let said: Vec<_> = out
        .iter()
        .filter_map(|o| match o {
            Out::Notify { title, body, .. } => Some((title.clone(), body.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].0.ends_with(": the limit has reset"), "{said:?}");
    assert_eq!(said[0].1, format!("{} can continue.", c.title));
    let out = tick(&mut m, at + Millis(2_000));
    assert!(!out.iter().any(|o| matches!(o, Out::Notify { .. })));
}

#[test]
fn a_limit_that_resets_on_another_day_says_the_day_and_one_long_past_is_not_notified() {
    // Tomorrow at 09:00.
    let m = limited(T0 + Millis::hours(21));
    let c = card(&m, "s").unwrap();
    assert_eq!(
        c.reset.as_deref(),
        Some("The limit resets tomorrow at 09:00.")
    );
    assert_eq!(c.aside.unwrap().label, "Wait until tomorrow 09:00");
    // Reset an hour ago when the app opened: the line says so, and no notification.
    let mut m = limited(T0 - Millis::hours(1));
    let c = card(&m, "s").unwrap();
    assert_eq!(c.reset.as_deref(), Some("The limit has reset."));
    assert!(c.aside.is_none());
    let out = tick(&mut m, T0 + Millis(1_000));
    assert!(!out.iter().any(|o| matches!(o, Out::Notify { .. })));
    // With no time known the card is as it was.
    let m = connected(&[("stopped", "s")]);
    let c = card(&m, "s").unwrap();
    assert!(c.reset.is_none());
    assert!(c.aside.is_none());
}

/// [`connected`], with the four tools connected on this machine.
fn with_four_tools(words: &[(&str, &str)]) -> AppModel {
    let mut m = connected(words);
    m.tools = Load::Shown(crate::load::Shown {
        data: serde_json::from_value(super::four_tools("connected")).unwrap(),
        at: T0,
        generation: 0,
    });
    m
}

fn labels(answers: &[crate::sessions::AnswerProps]) -> Vec<(String, String)> {
    answers
        .iter()
        .map(|a| (a.key.clone(), a.label.clone()))
        .collect()
}

#[test]
fn a_your_turn_card_and_the_pane_ask_another_provider_to_review() {
    let mut m = with_four_tools(&[("stopped", "s"), ("waiting", "y")]);
    let pair = |k: &str, l: &str| (k.to_owned(), l.to_owned());
    // The your-turn card: Open, then one button per other provider, then Clear.
    let y = card(&m, "y").unwrap();
    assert_eq!(
        labels(&y.answers),
        [
            pair("1", "Open"),
            pair("2", "Ask Antigravity to review"),
            pair("3", "Ask Codex to review"),
            pair("4", "Ask Grok Build to review"),
        ]
    );
    assert_eq!(y.aside.unwrap().key, "5");
    // A stopped card offers to continue, not to review.
    let s = card(&m, "s").unwrap();
    assert!(
        s.answers.iter().all(|a| !a.label.starts_with("Ask")),
        "{s:?}"
    );
    // Its pane does, numbered after the card's buttons.
    let pane = now(&m).selected.unwrap();
    assert_eq!(pane.session, "s");
    let after = s.answers.len() + usize::from(s.aside.is_some());
    assert_eq!(
        labels(&pane.review),
        [
            pair(&(after + 1).to_string(), "Ask Antigravity to review"),
            pair(&(after + 2).to_string(), "Ask Codex to review"),
            pair(&(after + 3).to_string(), "Ask Grok Build to review"),
        ]
    );
    // The key runs it at once: no undo, and nothing else is asked.
    let out = key(&mut m, SessionsKey::Number(after as u8 + 2));
    let ask = ask_for(&out, "/local/review/start");
    assert_eq!(
        ask.body,
        Some(json!({"session": "s", "with": "codex"})),
        "{ask:?}"
    );
    assert_eq!(asks(&out).len(), 1);
    assert!(now(&m).undo.is_none());
    // While it is asked, the buttons wait.
    assert!(now(&m).selected.unwrap().review.iter().all(|a| !a.enabled));
    let out = answer(
        &mut m,
        &ask,
        json!({
            "script": "/w/shop/.rondun/review/start.sh",
            "folder": "/w/shop",
            "command": "sh /w/shop/.rondun/review/start.sh",
            "file": "reviews/2026-12-16-fix-the-login-page.md"
        }),
    );
    assert!(
        out.contains(&Out::OpenTerminal {
            folder: "/w/shop".into(),
            command: "sh /w/shop/.rondun/review/start.sh".into(),
        }),
        "{out:?}"
    );
    assert!(now(&m).selected.unwrap().review.iter().all(|a| a.enabled));

    // On the your-turn card, its pane shows the card's own numbers; a refusal says why on both.
    key(&mut m, SessionsKey::Down);
    let pane = now(&m).selected.unwrap();
    assert_eq!(pane.session, "y");
    assert_eq!(
        labels(&pane.review),
        [
            pair("2", "Ask Antigravity to review"),
            pair("3", "Ask Codex to review"),
            pair("4", "Ask Grok Build to review"),
        ]
    );
    let out = key(&mut m, SessionsKey::Number(4));
    let ask = ask_for(&out, "/local/review/start");
    assert_eq!(ask.body, Some(json!({"session": "y", "with": "cursor"})));
    let said = "Grok Build was not found on this computer.";
    let out = m.update(Msg::Answer {
        id: ask.id,
        status: 403,
        body: json!({"error": {"code": "not_allowed", "message": said}}),
        now: T0,
    });
    assert!(!out.iter().any(|o| matches!(o, Out::OpenTerminal { .. })));
    assert_eq!(card(&m, "y").unwrap().note.as_deref(), Some(said));
    assert_eq!(now(&m).selected.unwrap().review_note.as_deref(), Some(said));
}

#[test]
fn a_review_is_not_offered_without_another_ready_provider() {
    // Only Claude Code is connected, and the session is Claude Code's.
    let m = connected(&[("waiting", "y")]);
    let y = card(&m, "y").unwrap();
    assert_eq!(labels(&y.answers), [("1".to_owned(), "Open".to_owned())]);
    assert!(now(&m).selected.unwrap().review.is_empty());
}

#[test]
fn connected_opencode_is_a_launch_choice() {
    let mut app = connected(&[("waiting", "session")]);
    let mut tools = super::four_tools("connected");
    tools["tools"] = json!([{"tool":"opencode","connection":"connected","found":true,"file":"plugins/rondun.js"}]);
    app.tools = Load::Shown(crate::load::Shown {
        data: serde_json::from_value(tools).unwrap(),
        at: T0,
        generation: 0,
    });
    assert_eq!(app.menu_providers()[0].name, "OpenCode");
    assert_eq!(app.default_continue_tool(None), Some(Agent::OpenCode));
    assert!(
        app.plan_start_providers()
            .iter()
            .any(|(tool, _)| tool == "opencode")
    );
    let command = crate::work::plan_start_command(Agent::OpenCode, "/repo", "/repo/plan.md");
    assert!(command.unwrap().starts_with("opencode --prompt '"));
}
