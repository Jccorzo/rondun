//! Links between sessions: a linked session leaves the list and asks for nothing, the question
//! about one that stopped, the picker, the undo, and what the plans and an old notification do.

use super::*;
use crate::links::{LinkLineProps, LinkPickerProps};
use crate::now::Group;
use crate::props::{Action, NowProps};
use crate::sessions::{AnswerProps, LineProps, SelectedProps};
use crate::style::{Mark, Tone};
use serde_json::{Value, json};

const HERE: &str = "3ac40000-0000-4000-8000-000000000001";

fn now(m: &AppModel) -> NowProps {
    m.now_props(m.now)
}

fn press(m: &mut AppModel, action: Action) -> Vec<Out> {
    let msg = action.msg(m.now, String::new).expect("a message");
    m.update(msg)
}

fn end(session: &str, agent: &str) -> Value {
    json!({"session": session, "agent": agent, "title": format!("Work of {session}")})
}

fn link(from: &str, to: &str, current: bool) -> Value {
    json!({
        "from": end(from, "claude-code"),
        "to": end(to, "codex"),
        "stopped_at": T0.0 - 1_000,
        "current": current,
        "actions": [{"action": "remove_link", "allowed": true}],
    })
}

/// A link of the stop `minutes` ago, which its source worked past two minutes later.
fn earlier(from: &str, to: &str, minutes: i64) -> Value {
    let mut l = link(from, to, false);
    l["stopped_at"] = (T0.0 - minutes * 60_000).into();
    l["back_at"] = (T0.0 - (minutes - 2) * 60_000).into();
    l
}

fn suggestion(from: &str, to: &str) -> Value {
    json!({
        "from": from,
        "stopped_at": T0.0 - 1_000,
        "to": end(to, "codex"),
        "reason": "same_plan",
        "at": T0.0,
    })
}

fn links(links: Value, suggestions: Value) -> Value {
    json!({"machine": HERE, "links": links, "suggestions": suggestions})
}

/// What both routes of links answer.
fn answered(l: Value) -> Value {
    let mut l = l;
    l["server_time"] = T0.0.into();
    l
}

/// The core's summary, with `l` as this machine's links.
fn summary(m: &mut AppModel, l: Option<Value>) {
    let mut s = json!({"server_time": T0.0, "sessions": []});
    if let Some(l) = l {
        s["links"] = l;
    }
    let g = m.next_generation;
    m.next_generation += 1;
    m.sessions_summary = std::mem::take(&mut m.sessions_summary)
        .request(g, T0)
        .answer(g, Ok(serde_json::from_value(s).expect("a summary")), T0);
}

/// The sessions the menu lists, and which of them ask for something.
fn in_menu(m: &AppModel) -> Vec<(String, bool)> {
    let menu = m.menu(T0);
    let asks = |r: &crate::menu::MenuRow| r.section == crate::menu::MenuSection::Attention;
    let sessions = menu.rows.iter();
    sessions
        .filter_map(|r| Some((r.session()?.to_owned(), asks(r))))
        .collect()
}

/// [`connected`], with this machine's links; the first session in the list is selected.
fn linked(words: &[(&str, &str)], l: Value) -> AppModel {
    let mut m = connected(words);
    summary(&mut m, Some(l));
    m
}

fn select(m: &mut AppModel, id: &str) -> SelectedProps {
    m.update(Msg::SelectSession(SessionId::new(id)));
    let s = now(m).selected.expect("a session is selected");
    assert_eq!(s.session, id);
    s
}

fn lines(m: &AppModel) -> Vec<LineProps> {
    now(m).groups.into_iter().flat_map(|g| g.lines).collect()
}

fn labels(answers: &[AnswerProps]) -> Vec<&str> {
    answers.iter().map(|a| a.label.as_str()).collect()
}

fn ids(m: &AppModel) -> Vec<String> {
    now(m)
        .groups
        .into_iter()
        .flat_map(|g| {
            g.cards
                .into_iter()
                .map(|c| c.id)
                .chain(g.lines.into_iter().map(|l| l.session))
                .collect::<Vec<_>>()
        })
        .collect()
}

fn open_work(m: &mut AppModel, id: &str) -> crate::props::WorkProps {
    m.update(Msg::OpenWork {
        session: SessionId::new(id),
    });
    let Screen::Work(w) = &m.screen else {
        panic!("the session's screen: {:?}", m.screen);
    };
    m.work_props(w, m.now)
}

#[test]
fn a_linked_session_asks_for_nothing_and_goes_to_history() {
    let mut m = connected(&[("stopped", "a"), ("working", "b")]);
    let repo = m.boards.keys().next().unwrap().clone();
    let board = m.boards.get_mut(&repo).unwrap().data_mut().unwrap();
    for s in board.sessions.iter_mut().filter(|s| s.id.0 == "b") {
        s.agent = Agent::Codex.into();
    }
    assert_eq!(m.shell_props().needs_you, 1);
    assert_eq!(in_menu(&m), [("a".into(), true), ("b".into(), false)]);
    summary(
        &mut m,
        Some(links(json!([link("a", "b", true)]), json!([]))),
    );
    assert_eq!(ids(&m), ["b"]);
    assert_eq!(m.shell_props().needs_you, 0);
    // Nor does the menu bar's menu name it.
    assert_eq!(in_menu(&m), [("b".into(), false)]);
    assert_eq!(m.menu(T0).badge, 0);
    let row = m.rows().into_iter().find(|r| r.session.0 == "a").unwrap();
    assert_eq!(row.group, Group::Ended);
    assert_eq!(row.style.word, "Continued in Codex");
    assert_eq!((row.style.mark, row.style.tone), (Mark::Joint, Tone::Ink));
    assert!(!row.can_continue() && !row.may_take_over());
    let history = m.history_props(T0);
    let shown = &history.days[0].rows[0];
    assert_eq!((shown.id.as_str(), shown.can_continue), ("a", false));

    // On its own screen: where the work went on, and nothing to hand over.
    let w = open_work(&mut m, "a");
    assert!(!w.is_stopped && !w.can_continue && !w.cont.allowed);
    assert_eq!(w.stop_headline, None);
    assert_eq!(w.cont.refused, "Continued in Codex");
    let why = w.facts.iter().find(|(k, _)| k == "Stopped").unwrap();
    assert!(why.1.contains("usage limit"), "{why:?}");
    let l = w.link.expect("the link");
    assert_eq!(l.lines[0].text, "Continued in Codex");
    assert!(l.lines[0].detail.starts_with("Work of b · "));
    let open = l.lines[0].open.as_ref().expect("a button");
    assert_eq!(open.action, Action::OpenWork("b".into()));
    assert!(l.ask.is_none() && !l.lines[0].past);

    // The other session says where the work came from.
    let w = open_work(&mut m, "b");
    assert_eq!(w.link.unwrap().lines[0].text, "Continued from Claude Code");

    // The link of the past: the session asks again, and both still say so.
    summary(
        &mut m,
        Some(links(json!([link("a", "b", false)]), json!([]))),
    );
    assert_eq!(m.shell_props().needs_you, 1);
    let w = open_work(&mut m, "a");
    assert!(w.is_stopped && w.can_continue);
    let l = w.link.unwrap();
    assert_eq!(l.lines[0].text, "Continued in Codex");
    assert!(l.lines[0].past && l.offer.is_some());
    let w = open_work(&mut m, "b");
    assert_eq!(w.link.unwrap().lines[0].text, "Continued from Claude Code");
}

#[test]
fn links_are_offered_only_for_the_persons_own_sessions_on_this_machine() {
    // An older core says nothing about links.
    let mut m = connected(&[("stopped", "a")]);
    assert!(select(&mut m, "a").link.is_none());
    assert!(open_work(&mut m, "a").link.is_none());
    m.update(Msg::OpenLinks {
        session: SessionId::new("a"),
        now: T0,
    });
    assert!(m.link_picker.is_none());
    summary(&mut m, Some(links(json!([]), json!([]))));
    let offer = open_work(&mut m, "a").link.unwrap().offer.unwrap();
    assert_eq!(offer.label, "Link existing session");
    assert!(offer.enabled);
    // The person's own session on another machine.
    let mut other = links(json!([]), json!([]));
    other["machine"] = "another".into();
    summary(&mut m, Some(other));
    assert!(open_work(&mut m, "a").link.is_none());
}

#[test]
fn one_question_links_the_two_sessions_and_undo_takes_it_back() {
    let ask = links(json!([]), json!([suggestion("a", "b")]));
    let mut m = linked(&[("stopped", "a"), ("working", "b")], ask.clone());
    let l = select(&mut m, "a").link.unwrap();
    let q = l.ask.expect("the question");
    assert_eq!(q.question, "Did you continue in Codex?");
    assert_eq!(
        q.reason,
        "Codex worked on the same plan after this session stopped."
    );
    assert!(q.detail.starts_with("Work of b · "), "{}", q.detail);
    assert_eq!(
        labels(&q.answers),
        ["Link sessions", "Choose another session", "Dismiss"]
    );
    assert!(l.offer.is_none(), "the question has its own button");

    let out = press(&mut m, q.answers[0].action.clone());
    let sent = ask_for(&out, "/v0/local/links");
    assert_eq!(
        sent.body,
        Some(json!({"from": "a", "to": "b", "stopped_at": T0.0 - 1_000, "decision": "linked"}))
    );
    // Not before the core said so, and not twice.
    assert_eq!(ids(&m), ["a", "b"]);
    assert!(now(&m).undo.is_none());
    let waiting = now(&m).selected.unwrap().link.unwrap().ask.unwrap();
    assert!(waiting.answers.iter().all(|a| !a.enabled));
    assert!(asks(&press(&mut m, q.answers[0].action.clone())).is_empty());

    let out = answer(
        &mut m,
        &sent,
        answered(links(json!([link("a", "b", true)]), json!([]))),
    );
    for read in ["/sessions/summary", "/local/plans", "/local/stops"] {
        ask_for(&out, read);
    }
    // The selection follows the work.
    assert_eq!(ids(&m), ["b"]);
    assert_eq!(now(&m).selected.unwrap().session, "b");
    assert_eq!(now(&m).undo.unwrap().text, "Sessions linked.");

    let out = m.update(Msg::Undo { now: T0 });
    let back = ask_for(&out, "/v0/local/links");
    assert_eq!(
        back.body,
        Some(json!({"from": "a", "to": "b", "stopped_at": T0.0 - 1_000, "decision": "dismissed"}))
    );
    answer(&mut m, &back, answered(links(json!([]), json!([]))));
    assert_eq!(ids(&m), ["a", "b"]);
    assert!(now(&m).undo.is_none());
}

#[test]
fn an_older_read_of_the_links_does_not_bring_a_session_back() {
    let mut m = linked(
        &[("stopped", "a"), ("working", "b")],
        links(json!([]), json!([suggestion("a", "b")])),
    );
    let mut out = Vec::new();
    m.read_sessions_summary(&mut out, T0);
    let old = ask_for(&out, "/sessions/summary");
    let q = select(&mut m, "a").link.unwrap().ask.unwrap();
    let sent = ask_for(
        &press(&mut m, q.answers[0].action.clone()),
        "/v0/local/links",
    );
    answer(
        &mut m,
        &sent,
        answered(links(json!([link("a", "b", true)]), json!([]))),
    );
    answer(
        &mut m,
        &old,
        json!({"server_time": T0.0, "sessions": [], "links": links(json!([]), json!([suggestion("a", "b")]))}),
    );
    assert_eq!(ids(&m), ["b"]);
}

#[test]
fn several_sessions_ask_which_and_none_is_chosen() {
    let mut m = linked(
        &[("stopped", "a"), ("working", "b"), ("waiting", "c")],
        links(
            json!([]),
            json!([suggestion("a", "b"), suggestion("a", "c")]),
        ),
    );
    let q = select(&mut m, "a").link.unwrap().ask.unwrap();
    assert_eq!(q.question, "Where did you continue?");
    assert_eq!((q.reason.as_str(), q.detail.as_str()), ("", ""));
    assert_eq!(labels(&q.answers), ["Choose session", "Dismiss"]);
    let out = press(&mut m, q.answers[1].action.clone());
    let sent: Vec<Value> = asks(&out)
        .into_iter()
        .filter(|a| a.path.ends_with("/v0/local/links"))
        .map(|a| a.body.unwrap())
        .collect();
    assert_eq!(sent.len(), 2);
    for (body, to) in sent.iter().zip(["b", "c"]) {
        assert_eq!(
            (&body["to"], &body["decision"]),
            (&json!(to), &json!("dismissed"))
        );
    }
}

#[test]
fn a_quiet_row_has_a_short_question() {
    let mut m = connected(&[("quiet", "q"), ("working", "b")]);
    // An old chat: it holds no work, so it is a row and not a card.
    let repo = m.boards.keys().next().unwrap().clone();
    let board = m.boards.get_mut(&repo).unwrap().data_mut().unwrap();
    board.items.clear();
    for s in &mut board.sessions {
        s.item = None;
    }
    let l = links(json!([]), json!([suggestion("q", "b")]));
    summary(&mut m, Some(l));
    let line = |id: &str| lines(&m).into_iter().find(|l| l.session == id).unwrap();
    assert_eq!(line("q").asks.as_deref(), Some("Where did you continue?"));
    assert!(line("q").spoken.ends_with("Where did you continue?"));
    assert_eq!(line("b").asks, None);
}

fn choices() -> Value {
    json!({
        "server_time": T0.0,
        "session": "a",
        "went_on": [
            {"other": end("b", "codex"), "stopped_at": T0.0 - 1_000, "word": "working",
             "worked_at": T0.0, "folder": "/Users/ana/shop", "reason": "same_plan"},
            {"other": end("c", "claude-code"), "stopped_at": T0.0 - 1_000, "word": "ended",
             "worked_at": T0.0},
        ],
        "came_from": [
            {"other": end("d", "opencode"), "stopped_at": T0.0 - 9_000, "word": "ended",
             "worked_at": T0.0 - 9_000},
        ],
    })
}

#[test]
fn the_picker_links_the_session_the_person_chose() {
    let mut m = linked(
        &[("stopped", "a"), ("working", "b")],
        links(json!([]), json!([])),
    );
    let offer = select(&mut m, "a").link.unwrap().offer.unwrap();
    let out = press(&mut m, offer.action);
    let read = ask_for(&out, "/v0/local/sessions/a/links");
    let p = m.link_picker_props(T0).unwrap();
    assert!(p.loading && !p.can_send && p.empty.is_none());
    answer(&mut m, &read, choices());

    let p = m.link_picker_props(T0).unwrap();
    assert_eq!(p.title, "Link existing session");
    let shown: Vec<(&str, Vec<&str>)> = p
        .lists
        .iter()
        .map(|l| {
            let rows = l.rows.iter().map(|r| r.session.as_str()).collect();
            (l.heading.as_str(), rows)
        })
        .collect();
    assert_eq!(
        shown,
        [
            ("Continued in", vec!["b", "c"]),
            ("Continued from", vec!["d"])
        ]
    );
    let first = &p.lists[0].rows[0];
    assert!(first.meta.starts_with("Codex · Working · last work "));
    assert!(first.meta.ends_with(" · /Users/ana/shop"));
    assert_eq!(first.reason.as_deref(), Some("Worked on the same plan"));
    // Nothing is chosen for the person, even with a reason to ask.
    assert!(!p.can_send && p.lists.iter().all(|l| l.rows.iter().all(|r| !r.picked)));
    assert!(asks(&press(&mut m, Action::SendLink)).is_empty());

    // The work came from the third one: it is the link's source.
    let action = p.lists[1].rows[0].action.clone();
    press(&mut m, action);
    let p = m.link_picker_props(T0).unwrap();
    assert!(p.can_send && p.lists[1].rows[0].picked);
    let out = press(&mut m, Action::SendLink);
    let sent = ask_for(&out, "/v0/local/links");
    assert_eq!(
        sent.body,
        Some(json!({"from": "d", "to": "a", "stopped_at": T0.0 - 9_000, "decision": "linked"}))
    );
    assert!(m.link_picker_props(T0).unwrap().busy);

    // Refused: the picker stays, says why, and reads the sessions again.
    let out = m.update(Msg::Answer {
        id: sent.id,
        status: 409,
        body: json!({"error": {"code": "stale", "message": "This session worked again since you looked. Nothing was linked."}}),
        now: T0,
    });
    ask_for(&out, "/v0/local/sessions/a/links");
    let p = m.link_picker_props(T0).unwrap();
    assert_eq!(
        p.failed.as_deref(),
        Some("This session worked again since you looked. Nothing was linked.")
    );
    assert!(!p.busy && now(&m).undo.is_none());

    // Linked: it closes.
    let out = press(&mut m, Action::SendLink);
    let sent = ask_for(&out, "/v0/local/links");
    assert_eq!(m.link_picker_props(T0).unwrap().failed, None);
    answer(
        &mut m,
        &sent,
        answered(links(json!([link("d", "a", true)]), json!([]))),
    );
    assert!(m.link_picker.is_none());
    assert_eq!(now(&m).undo.unwrap().text, "Sessions linked.");
    // The person is still on the session the work came to.
    assert_eq!(now(&m).selected.unwrap().session, "a");
}

#[test]
fn the_picker_says_when_there_is_nothing_and_escape_closes_it() {
    let mut m = linked(&[("stopped", "a")], links(json!([]), json!([])));
    let out = press(&mut m, Action::OpenLinks("a".into()));
    let read = ask_for(&out, "/v0/local/sessions/a/links");
    answer(
        &mut m,
        &read,
        json!({"server_time": T0.0, "session": "a", "went_on": [], "came_from": []}),
    );
    let p = m.link_picker_props(T0).unwrap();
    assert_eq!(
        p.empty.as_deref(),
        Some("There is no other session here to link yet.")
    );
    // The keys of Sessions wait while it is open.
    let out = m.update(Msg::SessionsKey {
        key: crate::sessions::SessionsKey::Number(1),
        typing: false,
        now: T0,
    });
    assert!(asks(&out).is_empty() && m.screen == Screen::Section(Section::Now));
    m.update(Msg::DismissOverlay);
    assert!(m.link_picker_props(T0).is_none());
}

#[test]
fn a_refused_answer_is_said_on_its_own_session() {
    let mut m = linked(
        &[("stopped", "a"), ("working", "b")],
        links(json!([]), json!([suggestion("a", "b")])),
    );
    let q = select(&mut m, "a").link.unwrap().ask.unwrap();
    let out = press(&mut m, q.answers[0].action.clone());
    let sent = ask_for(&out, "/v0/local/links");
    m.update(Msg::Answer {
        id: sent.id,
        status: 409,
        body: json!({"error": {"code": "stale", "message": "It worked again."}}),
        now: T0,
    });
    let l = now(&m).selected.unwrap().link.unwrap();
    assert_eq!(l.failed.as_deref(), Some("It worked again."));
    assert!(l.ask.unwrap().answers.iter().all(|a| a.enabled));
    assert_eq!(select(&mut m, "b").link.unwrap().failed, None);
}

#[test]
fn a_linked_session_still_says_why_it_stopped_when_the_board_forgot() {
    let mut l = link("a", "b", true);
    l["pause_reason"] = "rate_limit".into();
    l["limit_resets_at"] = (T0.0 + 3_600_000).into();
    let mut m = linked(
        &[("quiet", "a"), ("working", "b")],
        links(json!([l]), json!([])),
    );
    let w = open_work(&mut m, "a");
    let (_, why) = w.facts.iter().find(|(k, _)| k == "Stopped").unwrap();
    assert!(
        why.starts_with("Claude Code hit its usage limit. "),
        "{why}"
    );
    // One that only went quiet has no reason to give.
    let l = links(json!([link("a", "b", true)]), json!([]));
    let mut m = linked(&[("quiet", "a"), ("working", "b")], l);
    let w = open_work(&mut m, "a");
    assert!(w.facts.iter().all(|(k, _)| k != "Stopped"));
}

#[test]
fn a_core_that_goes_away_during_a_decision_leaves_nothing_waiting() {
    let mut m = linked(
        &[("stopped", "a"), ("working", "b")],
        links(json!([]), json!([suggestion("a", "b")])),
    );
    let q = select(&mut m, "a").link.unwrap().ask.unwrap();
    ask_for(
        &press(&mut m, q.answers[0].action.clone()),
        "/v0/local/links",
    );
    m.update(Msg::Disconnected { now: T0 });
    let failed = |m: &AppModel| now(m).selected.unwrap().link.unwrap().failed;
    assert!(failed(&m).is_some());
    let out = connects(&mut m);
    for read in ["/sessions/summary", "/local/plans", "/local/stops"] {
        ask_for(&out, read);
    }
    // What the core says now is what counts.
    assert_eq!(failed(&m), None);
}

fn connects(m: &mut AppModel) -> Vec<Out> {
    m.update(Msg::Connected {
        core_version: "0.1.0".into(),
        compatible: true,
        now: T0,
    })
}

#[test]
fn an_open_picker_is_read_again_when_the_core_comes_back() {
    let mut m = linked(&[("stopped", "a")], links(json!([]), json!([])));
    ask_for(
        &press(&mut m, Action::OpenLinks("a".into())),
        "/v0/local/sessions/a/links",
    );
    m.update(Msg::Disconnected { now: T0 });
    assert!(m.link_picker_props(T0).unwrap().failed.is_some());
    let read = ask_for(&connects(&mut m), "/v0/local/sessions/a/links");
    answer(&mut m, &read, choices());
    let p = m.link_picker_props(T0).unwrap();
    assert_eq!((p.failed, p.lists.is_empty()), (None, false));
}

#[test]
fn a_link_made_from_an_old_session_opens_the_one_it_shows_on() {
    let mut m = linked(
        &[("ended", "a1"), ("quiet", "a"), ("working", "b")],
        links(json!([]), json!([])),
    );
    open_work(&mut m, "a1");
    let read = ask_for(
        &press(&mut m, Action::OpenLinks("a1".into())),
        "/v0/local/sessions/a1/links",
    );
    // Its conversation was opened again: it is `a` now.
    answer(&mut m, &read, choices());
    press(
        &mut m,
        Action::PickLink {
            went_on: true,
            other: "b".into(),
            stopped_at: T0.0 - 1_000,
        },
    );
    let out = press(&mut m, Action::SendLink);
    let sent = ask_for(&out, "/v0/local/links");
    let said = answered(links(json!([link("a", "b", true)]), json!([])));
    answer(&mut m, &sent, said);
    let Screen::Work(w) = &m.screen else {
        panic!("the session shows");
    };
    assert_eq!(w.session.0, "a");
    let l = m.work_props(w, T0).link.unwrap();
    assert_eq!(l.lines[0].text, "Continued in Codex");
}

#[test]
fn there_and_back_gives_two_lines_with_buttons_of_their_own() {
    let mut back = link("b", "a", true);
    back["from"]["agent"] = "codex".into();
    back["to"]["agent"] = "claude-code".into();
    let mut m = linked(
        &[("working", "a"), ("stopped", "b")],
        links(json!([back, link("a", "b", false)]), json!([])),
    );
    let lines = open_work(&mut m, "b").link.unwrap().lines;
    assert_eq!(lines.len(), 2);
    assert_ids_differ(&lines);
}

/// No two of these lines, or of their buttons, have one id.
fn assert_ids_differ(lines: &[LinkLineProps]) {
    let buttons = |l: &LinkLineProps| {
        let both = [&l.open, &l.remove];
        both.map(|b| b.as_ref().map(|b| b.id.clone()))
    };
    let ids: Vec<String> = lines
        .iter()
        .flat_map(|l| buttons(l).into_iter().flatten().chain([l.id.clone()]))
        .collect();
    let all: std::collections::BTreeSet<&String> = ids.iter().collect();
    assert_eq!(all.len(), ids.len(), "{ids:?}");
}

#[test]
fn a_link_is_taken_back_only_while_the_core_can_do_it() {
    let mut m = linked(
        &[("stopped", "a"), ("working", "b")],
        links(json!([]), json!([suggestion("a", "b")])),
    );
    let q = select(&mut m, "a").link.unwrap().ask.unwrap();
    let out = press(&mut m, q.answers[0].action.clone());
    let sent = ask_for(&out, "/v0/local/links");
    let said = answered(links(json!([link("a", "b", true)]), json!([])));
    answer(&mut m, &sent, said);
    m.update(Msg::Disconnected { now: T0 });
    assert!(asks(&m.update(Msg::Undo { now: T0 })).is_empty());
    let key = crate::sessions::SessionsKey::Undo;
    let typing = false;
    let by_key = m.update(Msg::SessionsKey {
        key,
        typing,
        now: T0,
    });
    assert!(asks(&by_key).is_empty());
    assert!(now(&m).undo.is_some(), "nothing was taken back yet");
    connects(&mut m);
    ask_for(&m.update(Msg::Undo { now: T0 }), "/v0/local/links");
}

#[test]
fn linking_from_the_hand_over_panel_closes_it() {
    // While the person picks a provider, and when the one they picked never started.
    let launched = Continue::Launched {
        tool: Agent::Codex,
        script: "/home/ana/start.sh".into(),
        launch: serde_json::from_value(json!("l1")).unwrap(),
        folder: "/home/ana/shop".into(),
        opened: true,
    };
    for waits in [None, Some(launched)] {
        let mut m = linked(
            &[("stopped", "a"), ("working", "b")],
            links(json!([]), json!([suggestion("a", "b")])),
        );
        open_work(&mut m, "a");
        m.update(Msg::SetWorkTab(WorkTab::Handover));
        let Screen::Work(w) = &mut m.screen else {
            panic!("the session shows");
        };
        assert!(matches!(w.cont, Continue::Picking { .. }));
        if let Some(waits) = waits {
            w.cont = waits;
        }
        let w = w.clone();
        let q = m.work_props(&w, T0).link.unwrap().ask.unwrap();
        let out = press(&mut m, q.answers[0].action.clone());
        let sent = ask_for(&out, "/v0/local/links");
        let said = answered(links(json!([link("a", "b", true)]), json!([])));
        answer(&mut m, &sent, said);
        let Screen::Work(w) = &m.screen else {
            panic!("the session shows");
        };
        assert_eq!((&w.cont, w.tab), (&Continue::Closed, WorkTab::Plan));
    }
}

#[test]
fn the_picker_closes_when_another_session_opens_and_not_on_a_read() {
    let mut m = linked(
        &[("stopped", "a"), ("working", "b")],
        links(json!([]), json!([])),
    );
    press(&mut m, Action::OpenLinks("a".into()));
    m.update(Msg::Tick { now: T0 });
    assert!(m.link_picker_props(T0).is_some());
    // From the menu bar or a notification.
    open_work(&mut m, "b");
    assert!(m.link_picker_props(T0).is_none());
}

#[test]
fn an_old_notification_starts_nothing_for_a_linked_session() {
    let mut m = linked(
        &[("stopped", "a"), ("working", "b")],
        links(json!([link("a", "b", true)]), json!([])),
    );
    let out = m.update(Msg::QuickContinue {
        session: SessionId::new("a"),
        tool: Some(Agent::Antigravity),
        now: T0,
    });
    assert_eq!(asks_ending(&out, "/continue/start"), 0);
    let Screen::Work(w) = &m.screen else {
        panic!("the session shows");
    };
    assert_eq!(w.cont, Continue::Closed);
    m.update(Msg::OpenWorkHandover {
        session: SessionId::new("a"),
    });
    let Screen::Work(w) = &m.screen else {
        panic!("the session shows");
    };
    assert_eq!(w.cont, Continue::Closed);
    // Nor from its own screen.
    m.update(Msg::SetWorkTab(WorkTab::Handover));
    m.update(Msg::PickTool(Agent::Antigravity));
    let out = m.update(Msg::StartLocalContinue { now: T0 });
    assert_eq!(asks_ending(&out, "/continue/start"), 0);
}

#[test]
fn a_linked_session_is_not_told_that_its_limit_reset() {
    let reset = T0.0 + 60_000;
    let notes = |l: Option<Value>| {
        let mut m = connected(&[("stopped", "a"), ("working", "b")]);
        let repo = m.boards.keys().next().unwrap().clone();
        let board = m.boards.get_mut(&repo).unwrap().data_mut().unwrap();
        for s in board.sessions.iter_mut().filter(|s| s.id.0 == "a") {
            s.limit_resets_at = Some(api::Time(reset));
        }
        summary(&mut m, l);
        let out = m.update(Msg::Tick {
            now: Millis(reset + 1_000),
        });
        out.iter()
            .filter(|o| matches!(o, Out::Notify { title, .. } if title.contains("limit has reset")))
            .count()
    };
    assert_eq!(notes(None), 1);
    assert_eq!(
        notes(Some(links(json!([link("a", "b", true)]), json!([])))),
        0
    );
}

#[test]
fn a_plan_keeps_its_author_first_and_a_link_asks_for_no_approval() {
    let mut m = linked(
        &[("working", "a"), ("working", "b")],
        links(json!([]), json!([])),
    );
    let plan = |session: &str, turns: Value| {
        json!({"server_time": T0.0, "plans": [{
            "project": {"id": "p1", "name": "shop"},
            "file": "f1",
            "path": "personal/plans/checkout.md",
            "title": "Checkout",
            "visibility": "personal",
            "approved": false,
            "summary": {"done": 1, "in_progress": 1, "pending": 2, "dropped": 0, "current_step": null},
            "session": session,
            // The tool that wrote the file last is not its author.
            "agents": ["codex"],
            "changed_at": T0.0,
            "turns": turns,
        }]})
    };
    let read = |m: &mut AppModel, list: Value| {
        m.plans = Load::Idle.request(1, T0).answer(
            1,
            Ok(serde_json::from_value(list).expect("plans")),
            T0,
        );
    };
    let turn = |s: &str, agent: &str, at: i64| json!({"session": s, "agent": agent, "at": at});
    read(
        &mut m,
        plan(
            "b",
            json!([turn("a", "claude-code", 1), turn("b", "codex", 2)]),
        ),
    );
    // rondun handed it over: the plan still waits for an answer, also when the person links
    // other work to that session.
    assert_eq!(m.needs_you_parts(), (1, 0));
    summary(
        &mut m,
        Some(links(json!([link("d", "b", true)]), json!([]))),
    );
    assert_eq!(m.needs_you_parts(), (1, 0));
    assert!(in_menu(&m).contains(&("b".into(), true)));
    summary(
        &mut m,
        Some(links(json!([link("a", "b", true)]), json!([]))),
    );
    m.update(Msg::SetPlansOrder(crate::plans::PlansOrder::ByProvider));
    let p = m.plans_props(T0);
    assert_eq!(p.groups[0].title, "Claude Code");
    let row = &p.groups[0].rows[0];
    let said = |row: &crate::plans::PlanRowProps| row.sentence[0].text.clone();
    assert!(said(row).starts_with("Claude Code, then Codex"));
    assert_eq!(row.agent.as_deref(), Some("claude-code"));
    assert_eq!(row.handed_to, ["codex"]);
    // Codex goes on with a plan made in Claude Code: there is nothing to approve in Codex.
    assert_eq!(m.needs_you_parts(), (0, 0));
    assert_eq!(in_menu(&m), [("b".into(), false)]);
    // Nor once the first conversation is on another plan, in a new session of its own.
    read(
        &mut m,
        plan(
            "b",
            json!([
                turn("a1", "claude-code", 1),
                turn("b", "codex", T0.0 - 1_000)
            ]),
        ),
    );
    assert_eq!(m.needs_you_parts(), (0, 0));
    // The person went back: every turn is named, and the icons once.
    summary(
        &mut m,
        Some(links(json!([link("a", "b", false)]), json!([]))),
    );
    read(
        &mut m,
        plan(
            "a",
            json!([
                turn("a", "claude-code", 1),
                turn("b", "codex", 2),
                turn("a", "claude-code", 3)
            ]),
        ),
    );
    let row = m.plans_props(T0).groups[0].rows[0].clone();
    assert!(said(&row).starts_with("Claude Code, then Codex, then Claude Code"));
    assert_eq!(row.agent.as_deref(), Some("claude-code"));
    assert_eq!(row.handed_to, ["codex"]);
    assert_eq!(m.needs_you_parts().0, 1, "its own plan waits for an answer");
}

// ---- The picker: search, keys, plans, earlier stops and who sees a link ----

/// The picker open for `a`, which stopped, with `choices` in it.
fn picker(choices: Value) -> AppModel {
    let mut m = linked(
        &[("stopped", "a"), ("working", "b")],
        links(json!([]), json!([])),
    );
    let out = press(&mut m, Action::OpenLinks("a".into()));
    answer(
        &mut m,
        &ask_for(&out, "/v0/local/sessions/a/links"),
        choices,
    );
    m
}

fn shown(m: &AppModel) -> LinkPickerProps {
    m.link_picker_props(T0).expect("the picker is open")
}

/// The other sessions the picker shows, in order.
fn offered(m: &AppModel) -> Vec<String> {
    let rows = shown(m).lists.into_iter().flat_map(|l| l.rows);
    rows.map(|r| r.session).collect()
}

/// Presses the row of `session` at place `n` among its rows.
fn pick(m: &mut AppModel, session: &str, n: usize) {
    let rows = shown(m).lists.into_iter().flat_map(|l| l.rows);
    let mut of = rows.filter(|r| r.session == session);
    let action = of.nth(n).expect("the row").action;
    press(m, action);
}

/// Presses [Link sessions] and gives what was sent.
fn send(m: &mut AppModel) -> Ask {
    let out = press(m, Action::SendLink);
    ask_for(&out, "/v0/local/links")
}

/// [`choices`], with one in another repository on another machine.
fn choices_elsewhere() -> Value {
    let mut c = choices();
    c["went_on"][1]["other"]["title"] = "Fix the footer".into();
    c["went_on"][1]["other"]["machine"] = json!({"id": "m2", "name": "Mac mini"});
    c["went_on"][1]["other"]["repository"] =
        json!({"id": "r2", "name": "Landing-page", "home": "team"});
    c
}

#[test]
fn the_picker_searches_every_name_a_row_has() {
    let mut m = picker(choices_elsewhere());
    let meta = &shown(&m).lists[0].rows[1].meta;
    assert!(meta.ends_with(" · Landing-page · Mac mini"), "{meta}");
    for (query, found) in [
        ("", vec!["b", "c", "d"]),
        ("OPENCODE", vec!["d"]),
        ("the footer", vec!["c"]),
        ("users/ana", vec!["b"]),
        ("landing", vec!["c"]),
        ("mac MINI claude", vec!["c"]),
        // This repository and this machine, which a row doesn't name.
        ("shop", vec!["b", "d"]),
        ("macbook", vec!["b", "d"]),
        ("nothing", vec![]),
    ] {
        press(&mut m, Action::SetLinkSearch(query.into()));
        let p = shown(&m);
        assert_eq!(offered(&m), found, "{query}");
        assert_eq!((p.no_match, p.empty), (found.is_empty(), None), "{query}");
        assert_eq!(p.search, query);
    }
    // Closed, a late word from the field changes nothing, and it opens empty.
    press(&mut m, Action::CloseLinks);
    press(&mut m, Action::SetLinkSearch("late".into()));
    assert!(m.link_picker.is_none());
    press(&mut m, Action::OpenLinks("a".into()));
    assert_eq!(shown(&m).search, "");
}

#[test]
fn a_session_the_search_hides_is_not_linked() {
    let mut m = picker(choices());
    pick(&mut m, "b", 0);
    press(&mut m, Action::SetLinkSearch("codex".into()));
    assert!(shown(&m).can_send, "it still shows");
    press(&mut m, Action::SetLinkSearch("opencode".into()));
    assert!(!shown(&m).can_send);
    assert!(asks(&press(&mut m, Action::SendLink)).is_empty());
}

#[test]
fn the_arrow_keys_go_through_all_the_lists() {
    let mut m = picker(choices());
    let picked = |m: &AppModel| {
        let rows = shown(m).lists.into_iter().flat_map(|l| l.rows);
        let of: Vec<String> = rows.filter(|r| r.picked).map(|r| r.session).collect();
        of.join(" ")
    };
    let step = |m: &mut AppModel, down| {
        press(m, Action::StepLink { down });
        picked(m)
    };
    assert_eq!(step(&mut m, true), "b");
    assert_eq!(step(&mut m, true), "c");
    assert_eq!(step(&mut m, true), "d");
    assert_eq!(step(&mut m, true), "d", "the last one");
    assert_eq!(step(&mut m, false), "c");
    // Only what the search leaves.
    press(&mut m, Action::SetLinkSearch("opencode".into()));
    assert_eq!(picked(&m), "");
    assert_eq!(step(&mut m, false), "d");
    assert_eq!(step(&mut m, false), "d", "the first one");
    press(&mut m, Action::SetLinkSearch("nothing".into()));
    assert_eq!(step(&mut m, true), "");
}

fn plan(file: &str, title: &str) -> Value {
    json!({"project": "p1", "file": file, "path": format!("personal/plans/{file}.md"), "title": title})
}

#[test]
fn the_person_chooses_the_plan_when_there_are_several() {
    let mut c = choices_elsewhere();
    c["plans"] = json!([plan("f1", "Checkout"), plan("f2", "Refunds")]);
    c["came_from"][0]["plans"] = json!([plan("f3", "Search"), plan("f4", "Filters")]);
    let mut m = picker(c.clone());
    assert_eq!(shown(&m).plan, None, "nothing is chosen yet");
    pick(&mut m, "b", 0);
    let p = shown(&m).plan.expect("two plans");
    assert_eq!((p.label.as_str(), p.title.as_str()), ("Plan", "Checkout"));
    let names: Vec<&str> = p.choices.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        names,
        [
            "Checkout · personal/plans/f1.md",
            "Refunds · personal/plans/f2.md"
        ]
    );
    // The one that shows as chosen is the one the core is told about, also when it is the first.
    let choose = |m: &mut AppModel, n: usize| {
        let action = shown(m).plan.unwrap().choices[n].1.clone();
        press(m, action);
    };
    choose(&mut m, 1);
    assert_eq!(shown(&m).plan.unwrap().title, "Refunds");
    choose(&mut m, 0);
    let sent = send(&mut m);
    assert_eq!(sent.body.as_ref().unwrap()["plan"], "f1");

    // Stale: it reads the sessions again and says why. The plan is no longer one of them.
    choose(&mut m, 1);
    c["plans"] = json!([plan("f1", "Checkout"), plan("f5", "Emails")]);
    let out = m.update(Msg::Answer {
        id: sent.id,
        status: 409,
        body: json!({"error": {"code": "stale", "message": "This session isn't on that plan any more."}}),
        now: T0,
    });
    let read = ask_for(&out, "/v0/local/sessions/a/links");
    answer(&mut m, &read, c);
    let p = shown(&m);
    assert_eq!(p.plan.unwrap().title, "Checkout");
    assert_eq!(
        p.failed.as_deref(),
        Some("This session isn't on that plan any more.")
    );
    choose(&mut m, 1);
    // The plan is the source's: another session the work went to keeps the choice, and one it
    // came from has plans of its own.
    pick(&mut m, "d", 0);
    assert_eq!(shown(&m).plan.unwrap().title, "Search");
    pick(&mut m, "b", 0);
    assert_eq!(shown(&m).plan.unwrap().title, "Checkout");
    choose(&mut m, 1);
    assert_eq!(send(&mut m).body.unwrap()["plan"], "f5");
}

#[test]
fn one_plan_or_another_machine_is_no_choice_of_plan() {
    let mut c = choices_elsewhere();
    c["plans"] = json!([plan("f1", "Checkout"), plan("f2", "Refunds")]);
    c["came_from"][0]["plans"] = json!([plan("f3", "Search")]);
    let mut m = picker(c);
    pick(&mut m, "d", 0);
    assert_eq!(shown(&m).plan, None, "one plan");
    // Chosen for a session here, then the other session is on another machine.
    pick(&mut m, "b", 0);
    let second = shown(&m).plan.unwrap().choices[1].1.clone();
    press(&mut m, second);
    pick(&mut m, "c", 0);
    assert_eq!(shown(&m).plan, None);
    assert_eq!(send(&mut m).body.unwrap().get("plan"), None);
}

/// [`choices`], where the work also went to `b` at two stops that `a` worked past.
fn choices_earlier() -> Value {
    let mut c = choices();
    for minutes in [30, 60] {
        let mut old = c["went_on"][0].clone();
        old.as_object_mut().unwrap().remove("reason");
        old["stopped_at"] = (T0.0 - minutes * 60_000).into();
        old["back_at"] = (T0.0 - (minutes - 2) * 60_000).into();
        c["went_on"].as_array_mut().unwrap().push(old);
    }
    c
}

#[test]
fn an_earlier_stop_has_its_own_list_and_leaves_the_session_as_it_is() {
    let mut m = picker(choices_earlier());
    let p = shown(&m);
    let headings: Vec<&str> = p.lists.iter().map(|l| l.heading.as_str()).collect();
    assert_eq!(
        headings,
        [
            "Continued in",
            "Continued in, before you came back",
            "Continued from"
        ]
    );
    let rows = &p.lists[1].rows;
    // One session, listed for each stop: the times tell the rows apart.
    assert_eq!(
        (rows[0].session.as_str(), rows[1].session.as_str()),
        ("b", "b")
    );
    assert_ne!(rows[0].id, rows[1].id);
    let time = |minutes: i64| crate::clock::when(Millis(T0.0 - minutes * 60_000), T0, Offset(0));
    let times = format!(" · stopped {}, back {}", time(60), time(58));
    assert!(rows[1].meta.contains(&times), "{}", rows[1].meta);

    // The third row of `b`: only that one is chosen.
    pick(&mut m, "b", 2);
    let lists = shown(&m).lists;
    let rows: Vec<bool> = lists
        .iter()
        .flat_map(|l| &l.rows)
        .map(|r| r.picked)
        .collect();
    assert_eq!(rows, [false, false, false, true, false]);
    let sent = send(&mut m);
    let said = |decision: &str| {
        json!({"from": "a", "to": "b", "stopped_at": T0.0 - 60 * 60_000,
               "back_at": T0.0 - 58 * 60_000, "decision": decision})
    };
    assert_eq!(sent.body, Some(said("linked")));
    let before = now(&m).selected.unwrap().session;
    assert_eq!(before, "a");
    let l = links(json!([earlier("a", "b", 60)]), json!([]));
    answer(&mut m, &sent, answered(l));
    assert!(m.link_picker.is_none());
    // The work came back: the session stays in the list, selected, and says where it went.
    let selected = now(&m).selected.unwrap();
    assert_eq!(
        (ids(&m), selected.session.as_str()),
        (vec!["a".into(), "b".into()], "a")
    );
    let line = &selected.link.unwrap().lines[0];
    assert_eq!(
        (line.text.as_str(), line.past),
        ("Continued in Codex", true)
    );
    let times = format!("Work of b · {}, back {}", time(60), time(58));
    assert_eq!(line.detail, times);
    // Undo, and [Remove link], name the same stop.
    let removes = line.remove.clone().expect("a button").action;
    let out = m.update(Msg::Undo { now: T0 });
    assert_eq!(
        ask_for(&out, "/v0/local/links").body,
        Some(said("dismissed"))
    );
    let l = links(json!([earlier("a", "b", 60)]), json!([]));
    answer(&mut m, &ask_for(&out, "/v0/local/links"), answered(l));
    let out = press(&mut m, removes);
    assert_eq!(
        ask_for(&out, "/v0/local/links").body,
        Some(said("dismissed"))
    );
}

#[test]
fn an_earlier_stop_offers_the_plans_of_then() {
    let mut c = choices_earlier();
    c["plans"] = json!([plan("f1", "Checkout"), plan("f2", "Refunds")]);
    // The rows of `b`: its present stop, one with two plans, and one with none.
    c["went_on"][2]["plans"] = json!([plan("f2", "Refunds"), plan("f3", "Search")]);
    let mut m = picker(c);
    let titles = |m: &AppModel| -> Vec<String> {
        let plan = shown(m).plan.into_iter();
        plan.flat_map(|p| p.choices).map(|(name, _)| name).collect()
    };
    let named = |file: &str, title: &str| format!("{title} · personal/plans/{file}.md");
    let refunds = named("f2", "Refunds");
    pick(&mut m, "b", 0);
    assert_eq!(titles(&m), [named("f1", "Checkout"), refunds.clone()]);
    pick(&mut m, "b", 2);
    assert_eq!(titles(&m), [""; 0]);
    assert_eq!(shown(&m).plan, None);
    pick(&mut m, "b", 1);
    assert_eq!(titles(&m), [refunds, named("f3", "Search")]);
    assert_eq!(send(&mut m).body.unwrap()["plan"], "f2");

    // The core takes the plan by itself when there is no choice: none at this stop.
    pick(&mut m, "b", 2);
    assert_eq!(send(&mut m).body.unwrap().get("plan"), None);
}

#[test]
fn an_earlier_stop_leaves_the_hand_over_panel_open() {
    let mut m = picker(choices_earlier());
    open_work(&mut m, "a");
    m.update(Msg::SetWorkTab(WorkTab::Handover));
    m.update(Msg::PickTool(Agent::Codex));
    let out = press(&mut m, Action::OpenLinks("a".into()));
    let read = ask_for(&out, "/v0/local/sessions/a/links");
    answer(&mut m, &read, choices_earlier());
    pick(&mut m, "b", 1);
    let sent = send(&mut m);
    let l = links(json!([earlier("a", "b", 30)]), json!([]));
    answer(&mut m, &sent, answered(l));
    let Screen::Work(w) = &m.screen else {
        panic!("the session shows");
    };
    let picking = Continue::Picking {
        tool: Some(Agent::Codex),
    };
    assert_eq!((&w.cont, w.tab), (&picking, WorkTab::Handover));
}

#[test]
fn the_source_shows_its_past_links_beside_the_current_one() {
    let mut elsewhere = earlier("a", "x", 90);
    elsewhere["to"]["agent"] = "opencode".into();
    let past = json!([
        link("a", "b", true),
        earlier("a", "b", 30),
        earlier("a", "b", 60),
        elsewhere,
        earlier("a", "b", 120),
    ]);
    let mut m = linked(
        &[("stopped", "a"), ("working", "b")],
        links(past, json!([])),
    );
    let lines = open_work(&mut m, "a").link.unwrap().lines;
    let said: Vec<(&str, bool)> = lines.iter().map(|l| (l.text.as_str(), l.past)).collect();
    assert_eq!(
        said,
        [
            ("Continued in Codex", false),
            ("Continued in Codex", true),
            ("Continued in Codex", true),
            ("Continued in OpenCode", true),
        ]
    );
    assert_ids_differ(&lines);
    // No board has the last one: there is nothing to open.
    assert!(lines[2].open.is_some() && lines[3].open.is_none());
}

/// Ana signed in, with this machine's repository in Acme and one of hers in her workspace.
fn in_acme(m: &mut AppModel) {
    let me: api::requests::MeAnswer = serde_json::from_value(testkit::example("me")).unwrap();
    let acme = me.teams[0].id.0.clone();
    let server = "https://sync.example.com".into();
    account_read(m, api::local::AccountAnswer::SignedIn { server, me });
    let mut list = testkit::example("local.repositories");
    list["repositories"][0]["team"] = acme.into();
    let mut out = Vec::new();
    m.read_repositories(&mut out, T0);
    answer(m, &ask_for(&out, "/local/repositories"), list);
}

#[test]
fn the_picker_says_who_sees_the_link() {
    const SEES: &str = "Your team sees the link too, where it sees both sessions.";
    const HERE: &str =
        "Only this computer shows this link: one of the two sessions is not in a team.";
    let mut c = choices();
    c["went_on"][0]["in_team"] = true.into();
    // `c` is in no team; `d` is in the person's own workspace.
    let notes = &testkit::example("me")["teams"][1]["repositories"][0];
    c["came_from"][0]["in_team"] = true.into();
    c["came_from"][0]["other"]["repository"] = notes.clone();
    let mut m = picker(c);
    let said = |m: &mut AppModel, session: &str| {
        pick(m, session, 0);
        shown(m).team
    };
    // Nobody is signed in: there is no team.
    assert_eq!(said(&mut m, "c"), None);
    in_acme(&mut m);
    press(&mut m, Action::SetLinkSearch("none".into()));
    press(&mut m, Action::SetLinkSearch(String::new()));
    assert_eq!(shown(&m).team, None, "nothing is chosen");
    assert_eq!(said(&mut m, "b").as_deref(), Some(SEES));
    assert_eq!(said(&mut m, "c").as_deref(), Some(HERE));
    assert_eq!(said(&mut m, "d"), None, "nobody else sees her workspace");
}

// ---- Links of teammates and of the person's other machines ----

#[test]
fn a_teammates_continued_session_says_so_and_offers_nothing() {
    let mut m = connected(&[("stopped", "a"), ("working", "b")]);
    in_acme(&mut m);
    let repo = m.boards.keys().next().unwrap().clone();
    let board = m.boards.get_mut(&repo).unwrap().data_mut().unwrap();
    for s in &mut board.sessions {
        s.person = serde_json::from_value(json!({"id": "ben", "name": "Ben"})).unwrap();
        s.machine = serde_json::from_value(json!({"id": "m3", "name": "Ben's laptop"})).unwrap();
    }
    let mut l = link("a", "b", true);
    for end in ["from", "to"] {
        l[end]["person"] = json!({"id": "ben", "name": "Ben"});
        l[end]["machine"] = json!({"id": "m3", "name": "Ben's laptop"});
    }
    l["to"]["repository"] = json!({"id": "r2", "name": "landing-page", "home": "team"});
    let refused = "Only the person of the sessions does.";
    l["actions"] = json!([{"action": "remove_link", "allowed": false, "reason": refused}]);
    let mut gone = l.clone();
    gone["from"]["session"] = "z".into();
    summary(&mut m, Some(links(json!([l, gone]), json!([]))));

    let row = m.rows().into_iter().find(|r| r.session.0 == "a").unwrap();
    assert_eq!(
        (row.group, row.person.as_deref()),
        (Group::Ended, Some("Ben"))
    );
    assert_eq!(row.style.word, "Continued in Codex");
    assert_eq!(m.history_props(T0).days[0].rows[0].id, "a");
    let l = open_work(&mut m, "a").link.expect("the line");
    let line = &l.lines[0];
    assert_eq!(line.text, "Continued in Codex");
    assert_eq!(line.place, "landing-page · Ben · Ben's laptop");
    assert!(line.remove.is_none(), "only Ben takes it back");
    assert!(line.open.is_some(), "the board has it");
    assert!(l.ask.is_none() && l.offer.is_none());
    // The other one: it came from two sessions, and one is on no board.
    let lines = open_work(&mut m, "b").link.unwrap().lines;
    assert_eq!(lines.len(), 2);
    assert!(lines[0].open.is_some() && lines[1].open.is_none());
}

#[test]
fn a_link_from_another_machine_can_be_taken_back_here() {
    let mut m = connected(&[("stopped", "a"), ("working", "b")]);
    // This machine is another one: both sessions are on the person's MacBook.
    let mut l = links(json!([link("a", "b", true)]), json!([suggestion("a", "b")]));
    l["machine"] = "here".into();
    let mac = json!({"id": HERE, "name": "Ana's MacBook"});
    for end in ["from", "to"] {
        l["links"][0][end]["machine"] = mac.clone();
    }
    summary(&mut m, Some(l));
    let l = open_work(&mut m, "a").link.expect("the line");
    assert_eq!(l.lines[0].place, "Ana's MacBook");
    assert!(l.ask.is_none() && l.offer.is_none());
    let remove = l.lines[0].remove.clone().expect("it is hers");
    let out = press(&mut m, remove.action);
    let sent = ask_for(&out, "/v0/local/links");
    assert_eq!(sent.body.unwrap()["decision"], "dismissed");
}

// ---- The switch for the questions ----

fn settings(link_questions: Option<&str>) -> Value {
    let mut s = testkit::example("local.settings");
    match link_questions {
        Some(on) => s["link_questions"] = on.into(),
        None => drop(s.as_object_mut().unwrap().remove("link_questions")),
    }
    s
}

#[test]
fn the_questions_have_a_switch_and_the_core_is_asked_again_after_it() {
    let mut m = linked(
        &[("stopped", "a"), ("working", "b")],
        links(json!([]), json!([suggestion("a", "b")])),
    );
    // An older core has no such setting: no switch, and it is never sent.
    assert_eq!(m.settings_props(T0).link_questions, None);
    assert!(asks(&press(&mut m, Action::SetLinkQuestions(false))).is_empty());
    let save = |m: &mut AppModel, action: Action, saved: Value| {
        let sent = ask_for(&press(m, action), "/local/settings");
        let out = answer(m, &sent, saved);
        (sent.body.unwrap(), out)
    };
    let other = Action::SetContinueWith("ask".into());
    let (body, _) = save(&mut m, other.clone(), settings(Some("on")));
    assert_eq!(body.get("link_questions"), None);
    assert_eq!(m.settings_props(T0).link_questions, Some(true));

    let (body, out) = save(
        &mut m,
        Action::SetLinkQuestions(false),
        settings(Some("off")),
    );
    assert_eq!(body["link_questions"], "off");
    assert_eq!(body["seen_version"], 3);
    assert_eq!(
        body["team_features"], "on",
        "the others are sent as they are"
    );
    assert_eq!(m.settings_props(T0).link_questions, Some(false));
    // The question shows until the core says there is none.
    assert!(select(&mut m, "a").link.unwrap().ask.is_some());
    let read = ask_for(&out, "/sessions/summary");
    let l = links(json!([]), json!([]));
    answer(
        &mut m,
        &read,
        json!({"server_time": T0.0, "sessions": [], "links": l}),
    );
    let l = select(&mut m, "a").link.unwrap();
    assert!(
        l.ask.is_none() && l.offer.is_some(),
        "linking by hand stays"
    );

    // Another setting asks for no new read.
    let (_, out) = save(&mut m, other, settings(Some("off")));
    assert!(asks(&out).is_empty(), "{out:?}");
}
