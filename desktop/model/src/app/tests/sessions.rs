//! The Sessions screen: its groups and their order, the counts of the pills and the summary,
//! the person filter, which card each session gets, and the answers each card allows.

use super::*;
use crate::now::{Filter, Whose};
use crate::props::Action;
use crate::sessions::CardProps;
use serde_json::{Value, json};

/// One session of a team board: its word, its id, whose it is, and whether the server lets the
/// person take its item over (`None`: no item).
struct S<'a>(&'a str, &'a str, &'a str, Option<bool>);

/// A board of a team whose sessions are `sessions`, signed in as Ana.
fn team(sessions: &[S]) -> AppModel {
    let mut m = connected(&[]);
    let me: api::requests::MeAnswer = serde_json::from_value(testkit::example("me")).unwrap();
    account_read(
        &mut m,
        api::local::AccountAnswer::SignedIn {
            server: "https://sync.example.com".into(),
            me,
        },
    );
    let mut b = board_with(&[]);
    let item = testkit::example("board")["items"][0].clone();
    let mut items = Vec::new();
    b["sessions"] = sessions
        .iter()
        .enumerate()
        .map(|(i, S(word, id, person, take_over))| {
            let mut s = testkit::example(&format!("session.{word}"));
            s.as_object_mut().unwrap().remove("server_time");
            s["id"] = (*id).into();
            s["person"]["name"] = (*person).into();
            s["last_event_at"] = (T0.0 - 60_000 * (i as i64 + 1)).into();
            match take_over {
                Some(allowed) => {
                    let item_id = format!("17e40000-0000-4000-8000-0000000001{i:02}");
                    s["item"] = item_id.clone().into();
                    let mut it = item.clone();
                    it["id"] = item_id.into();
                    it["actions"] = json!([
                        {"action": "take_over", "allowed": allowed},
                        {"action": "hold_back", "allowed": true},
                    ]);
                    items.push(it);
                }
                None => s["item"] = Value::Null,
            }
            s
        })
        .collect();
    b["items"] = items.into();
    let repo = m.boards.keys().next().unwrap().clone();
    let out = m.update(Msg::Event {
        repository: repo,
        kind: FeedKind::Session.into(),
        entity: "x".into(),
        now: T0,
    });
    answer(&mut m, &ask_for(&out, "/board"), b);
    m
}

fn titles(m: &AppModel) -> Vec<String> {
    m.now_props(T0)
        .groups
        .iter()
        .map(|g| format!("{} {}", g.title, g.count))
        .collect()
}

/// The sessions on screen, in order, as "id:card" or "id" for a compact row.
fn order(m: &AppModel) -> Vec<String> {
    m.now_props(T0)
        .groups
        .iter()
        .flat_map(|g| {
            g.cards
                .iter()
                .map(|c| format!("{}:{}", c.id, c.status))
                .chain(g.lines.iter().map(|l| l.session.clone()))
                .collect::<Vec<_>>()
        })
        .collect()
}

fn card(m: &AppModel, id: &str) -> CardProps {
    m.now_props(T0)
        .groups
        .into_iter()
        .flat_map(|g| g.cards)
        .find(|c| c.id == id)
        .unwrap_or_else(|| panic!("no card {id}: {:?}", order(m)))
}

#[test]
fn the_groups_come_in_order_and_cards_go_before_rows() {
    let m = connected(&[
        ("working", "w"),
        ("waiting", "y"),
        ("quiet", "q"),
        ("stopped", "s"),
    ]);
    assert_eq!(
        titles(&m),
        ["Needs you 2", "Your turn 1", "Working 1"],
        "{:?}",
        order(&m)
    );
    let o = order(&m);
    assert!(o[0].starts_with("s:Stopped"), "{o:?}");
    // The quiet session holds its work: it needs the person too.
    assert!(o[1].starts_with("q:"), "{o:?}");
    assert!(o[2].starts_with("y:Your turn"), "{o:?}");
    assert_eq!(o[3], "w");
    let now = m.now_props(T0);
    assert_eq!(now.summary, "2 need you · 1 your turn · 1 working");
    let pills: Vec<(String, u32, bool)> = now
        .pills
        .iter()
        .map(|p| (p.label.clone(), p.count, p.selected))
        .collect();
    assert_eq!(
        pills,
        [
            ("All".into(), 4, true),
            ("Needs you".into(), 2, false),
            ("Your turn".into(), 1, false),
            ("Working".into(), 1, false),
            ("Quiet".into(), 0, false),
        ]
    );
    // Alone, nobody's name shows.
    assert!(!now.has_teammates);
    assert!(card(&m, "s").badge.is_none());
    assert!(m.shell_props().agents.people.len() == 1);
    assert!(!m.shell_props().agents.by_person);
}

#[test]
fn a_pill_shows_one_group_and_keeps_the_counts() {
    let mut m = connected(&[("working", "w"), ("waiting", "y"), ("stopped", "s")]);
    m.update(Msg::SetSessionsFilter(Filter::Working));
    let now = m.now_props(T0);
    assert_eq!(order(&m), ["w"]);
    assert_eq!(now.pills[0].count, 3);
    assert!(now.pills[3].selected);
    // The selected session follows what is shown.
    assert_eq!(now.selected.expect("one is selected").session, "w");
    m.update(Msg::SetSessionsFilter(Filter::Quiet));
    let now = m.now_props(T0);
    assert!(now.groups.is_empty());
    let empty = now.empty.expect("says the group is empty");
    assert_eq!(empty.title, "No quiet sessions");
    assert_eq!(empty.action, crate::props::LiveEmptyAction::All);
    assert!(now.selected.is_none());
}

#[test]
fn an_empty_person_filter_offers_to_show_everyone() {
    let mut m = team(&[S("working", "w", "Ben", None)]);
    m.update(Msg::FilterPerson(Some(Whose::Mine)));
    let empty = m.now_props(T0).empty.expect("no sessions of my own");
    assert_eq!(empty.action, crate::props::LiveEmptyAction::Everyone);
    m.update(Msg::FilterPerson(None));
    assert!(m.now_props(T0).empty.is_none());
}

#[test]
fn my_stopped_session_offers_to_continue_in_each_ready_provider() {
    let m = connected(&[("stopped", "s")]);
    let c = card(&m, "s");
    assert_eq!(c.status, "Stopped: usage limit");
    assert!(c.text.starts_with("It stopped"), "{}", c.text);
    assert!(!c.answers.is_empty());
    assert!(c.answers[0].primary);
    assert!(c.answers.iter().skip(1).all(|a| !a.primary));
    for (i, a) in c.answers.iter().enumerate() {
        assert_eq!(a.key, (i + 1).to_string());
        assert!(
            matches!(&a.action, Action::QuickContinue { session, .. } if session == "s"),
            "{a:?}"
        );
        assert!(a.label.starts_with("Continue"), "{}", a.label);
    }
}

#[test]
fn a_teammates_session_is_a_take_over_card_only_when_the_server_allows_it() {
    let m = team(&[
        S("stopped", "mine", "Ana", None),
        S("stopped", "ben-may", "Ben", Some(true)),
        S("stopped", "ben-may-not", "Ben", Some(false)),
        S("working", "chloe", "Chloe", None),
    ]);
    let now = m.now_props(T0);
    assert!(now.has_teammates);
    let o = order(&m);
    assert!(o[0].starts_with("mine:Stopped"), "{o:?}");
    assert!(o[1].starts_with("ben-may:Stopped"), "{o:?}");
    // The one Ana may not take over asks nothing of her: a row under Their turn, with its
    // own word.
    assert!(!o.iter().any(|x| x.starts_with("ben-may-not:")), "{o:?}");
    let theirs = now.groups.last().unwrap();
    assert_eq!(theirs.title, "Their turn");
    assert_eq!(theirs.lines[0].session, "ben-may-not");
    assert!(theirs.lines[0].status.starts_with("Stopped"));

    let ben = card(&m, "ben-may");
    assert_eq!(ben.who.as_deref(), Some("Ben"));
    assert_eq!(ben.badge.as_ref().unwrap().initial, "B");
    assert!(ben.text.contains("You may take it over"), "{}", ben.text);
    assert!(
        ben.answers
            .iter()
            .all(|a| a.label.starts_with("Take it over")),
        "{:?}",
        ben.answers
    );
    let mine = card(&m, "mine");
    assert_eq!(mine.who.as_deref(), Some("You"));
    assert!(mine.badge.unwrap().mine);
}

#[test]
fn a_person_filter_shows_their_sessions_and_show_everyone_clears_it() {
    let mut m = team(&[
        S("stopped", "mine", "Ana", None),
        S("working", "ben", "Ben", None),
        S("waiting", "ben2", "Ben", None),
        S("working", "chloe", "Chloe", None),
    ]);
    let agents = m.shell_props().agents;
    assert!(agents.by_person);
    let names: Vec<(String, u32)> = agents
        .people
        .iter()
        .map(|p| (p.name.clone(), p.count))
        .collect();
    assert_eq!(
        names,
        [("You".into(), 1), ("Ben".into(), 2), ("Chloe".into(), 1)]
    );
    assert_eq!(agents.legend.len(), 5);

    m.update(Msg::FilterPerson(Some(Whose::Teammate("Ben".into()))));
    let now = m.now_props(T0);
    assert_eq!(now.person.as_deref(), Some("Ben"));
    assert_eq!(order(&m).len(), 2);
    assert!(order(&m).iter().all(|o| o.starts_with("ben")));
    assert!(
        now.summary.starts_with("Ben's sessions · "),
        "{}",
        now.summary
    );
    assert_eq!(now.pills[0].count, 2);
    assert!(m.shell_props().agents.people[1].on);

    m.update(Msg::FilterPerson(Some(Whose::Mine)));
    assert_eq!(order(&m).len(), 1);
    m.update(Msg::FilterPerson(None));
    assert_eq!(order(&m).len(), 4);
    assert!(m.now_props(T0).person.is_none());
}

/// Gives `session` a plan nobody approved yet.
fn plan_to_approve(m: &mut AppModel, session: &str) {
    let list = json!({"server_time": T0.0, "plans": [{
        "project": {"id": "p1", "name": "shop"},
        "file": "f1",
        "path": "personal/plans/checkout.md",
        "title": "Checkout",
        "visibility": "personal",
        "approved": false,
        "summary": {"done": 1, "in_progress": 1, "pending": 2, "dropped": 0, "current_step": null},
        "session": session,
        "agents": ["claude-code"],
        "changed_at": T0.0,
    }]});
    m.plans =
        Load::Idle
            .request(1, T0)
            .answer(1, Ok(serde_json::from_value(list).expect("plans")), T0);
}

#[test]
fn a_plan_not_approved_is_a_card_that_opens_the_plan() {
    let mut m = connected(&[("working", "w")]);
    plan_to_approve(&mut m, "w");
    let c = card(&m, "w");
    assert_eq!(c.status, "Plan to approve");
    assert_eq!(m.now_props(T0).groups[0].title, "Needs you");
    assert_eq!(c.answers.len(), 1);
    assert_eq!(c.answers[0].label, "Open the plan");
    assert!(matches!(c.answers[0].action, Action::OpenPlanFile(..)));
    // Opening needs no core that writes.
    assert!(c.answers[0].enabled);
}

/// What the menu bar's popover pins at its top: the rows of both sections that wait for the
/// person, by session, with the reason each gives.
fn pinned(m: &AppModel) -> Vec<(String, Option<String>)> {
    use crate::menu::{MenuAction, MenuSection};
    m.menu(T0)
        .rows
        .into_iter()
        .filter(|r| matches!(r.section, MenuSection::Attention | MenuSection::Waiting))
        .map(|r| {
            let id = match r.action {
                MenuAction::OpenWork(id) => id,
                other => format!("{other:?}"),
            };
            (id, r.context.and_then(|c| c.reason))
        })
        .collect()
}

#[test]
fn the_menu_pins_every_session_its_number_counts() {
    // A plan to approve on a session that works: it is counted, so it is pinned and says why.
    let mut m = connected(&[("working", "w"), ("working", "other")]);
    plan_to_approve(&mut m, "w");
    let menu = m.menu(T0);
    assert_eq!(menu.badge, 1);
    assert_eq!(menu.rows[0].text, "1 session needs you");
    let row = &menu.rows[1];
    assert_eq!(row.tone, Some(crate::style::Tone::Warn));
    assert!(row.detail.starts_with("Plan to approve · "), "{row:?}");
    assert_eq!(row.continue_action, None);
    assert_eq!(
        pinned(&m),
        [("w".to_owned(), Some("Plan to approve".to_owned()))]
    );

    // Every kind of session: what Sessions' Needs you holds is pinned, whatever the number.
    let mut m = team(&[
        S("stopped", "mine", "Ana", None),
        S("quiet", "ben-held", "Ben", Some(true)),
        S("stopped", "ben-not", "Ben", Some(false)),
        S("waiting", "turn", "Ana", None),
        S("waiting", "plan", "Ana", None),
        S("working", "busy", "Ana", None),
    ]);
    plan_to_approve(&mut m, "plan");
    let entries = m.session_entries(&m.rows());
    let counted: Vec<&str> = entries
        .iter()
        .filter(|e| e.group == crate::now::Group::NeedsYou)
        .filter_map(|e| Some(e.row.as_ref()?.session.0.as_str()))
        .collect();
    assert_eq!(m.menu(T0).badge as usize, counted.len());
    let pinned: Vec<String> = pinned(&m).into_iter().map(|(id, _)| id).collect();
    assert_eq!(counted, ["mine", "ben-held", "plan"]);
    assert_eq!(pinned, ["mine", "ben-held", "plan", "turn"]);
}

#[test]
fn a_click_in_the_menu_changes_the_view_and_saves_it() {
    use crate::menu::{MenuView, ViewChange, WorkingList};
    let mut m = connected(&[("working", "w")]);
    assert_eq!(m.menu(T0).view, MenuView::default());
    let place = m.menu(T0).projects[0].id.clone();
    let mut saved = String::new();
    for change in [
        ViewChange::List(WorkingList::Recent),
        ViewChange::Turn { open: false },
        ViewChange::Project {
            id: place.clone(),
            open: false,
        },
    ] {
        let out = m.update(Msg::ChangeMenuView(change));
        let [Out::SaveMenuView(text)] = out.as_slice() else {
            panic!("one file to write: {out:?}");
        };
        saved = text.clone();
        assert_eq!(MenuView::read(saved.as_bytes()), m.menu_view);
    }
    let view = m.menu(T0).view;
    assert_eq!(view.list, WorkingList::Recent);
    assert!(view.turn_closed && !view.is_open(&place));
    // The next start reads the same view.
    let mut next = connected(&[("working", "w")]);
    next.menu_view = MenuView::read(saved.as_bytes());
    assert_eq!(next.menu(T0).view, view);
}

#[test]
fn your_turn_opens_the_session() {
    let m = connected(&[("waiting", "y")]);
    let c = card(&m, "y");
    assert!(c.text.contains("waits for your next message"), "{}", c.text);
    assert_eq!(c.answers.len(), 1);
    assert_eq!(c.answers[0].action, Action::OpenWork("y".into()));
}

/// The selected session's files: the core's list with "+31 −4" where the checkpoint counted
/// lines and one line that says what the counts are; without counts, the plain paths and no
/// line.
#[test]
fn the_selected_sessions_files_show_their_line_counts() {
    let mut m = connected(&[("working", "w"), ("waiting", "y")]);
    let at = T0.0 - 3 * 60_000;
    // No git: the files the session edited, no counts, no line about them.
    let out = m.update(Msg::SelectSession(SessionId::new("w")));
    answer(
        &mut m,
        &ask_for(&out, "/w/workspace"),
        json!({
            "server_time": T0.0,
            "session": "w",
            "changed": [{"path": "notes.md", "at": at}]
        }),
    );
    let sel = m.now_props(T0).selected.unwrap();
    assert_eq!(sel.files.len(), 1);
    assert_eq!(sel.files[0].added, None);
    assert_eq!(sel.files_note, None);

    // With a checkpoint: the counts, and what they are.
    let out = m.update(Msg::SelectSession(SessionId::new("y")));
    let ask = ask_for(&out, "/y/workspace");
    answer(
        &mut m,
        &ask,
        json!({
            "server_time": T0.0,
            "session": "y",
            "changed": [
                {"path": "src/cart.rs", "at": at, "added": 31, "removed": 4},
                {"path": "logo.png", "at": at},
                {"path": "Cargo.lock", "added": 2, "removed": 2}
            ],
            "counted_at": T0.0 - 60_000
        }),
    );
    let sel = m.now_props(T0).selected.unwrap();
    let files: Vec<(&str, Option<&str>, Option<&str>)> = sel
        .files
        .iter()
        .map(|f| (f.path.as_str(), f.added.as_deref(), f.removed.as_deref()))
        .collect();
    assert_eq!(
        files,
        [
            ("src/cart.rs", Some("+31"), Some("\u{2212}4")),
            ("logo.png", None, None),
            ("Cargo.lock", Some("+2"), Some("\u{2212}2")),
        ]
    );
    assert!(sel.files[0].when.starts_with("edited "));
    assert_eq!(sel.files[2].when, "");
    assert_eq!(
        sel.files[0].spoken,
        format!(
            "src/cart.rs, 31 lines added, 4 removed, {}",
            sel.files[0].when
        )
    );
    assert!(
        sel.files_note
            .as_deref()
            .is_some_and(|n| n.starts_with("Lines not committed yet at the checkpoint of ")),
        "{:?}",
        sel.files_note
    );
}

#[test]
fn selecting_a_session_reads_its_plan_and_files() {
    let mut m = connected(&[("working", "w"), ("waiting", "y")]);
    let out = m.update(Msg::SelectSession(SessionId::new("w")));
    assert!(asks(&out).iter().any(|a| a.path.contains("/w")), "{out:?}");
    let now = m.now_props(T0);
    assert_eq!(now.selected.unwrap().session, "w");
    let line = now
        .groups
        .iter()
        .flat_map(|g| &g.lines)
        .find(|l| l.session == "w")
        .unwrap();
    assert!(line.selected);
}

#[test]
fn a_teammates_waiting_session_is_their_turn_and_never_reads_your_turn() {
    let mut m = team(&[
        S("waiting", "mine", "Ana", None),
        S("waiting", "ben", "Ben", Some(true)),
        S("working", "chloe", "Chloe", None),
    ]);
    let now = m.now_props(T0);
    let titles: Vec<&str> = now.groups.iter().map(|g| g.title.as_str()).collect();
    assert_eq!(titles, ["Your turn", "Working", "Their turn"]);
    let ben = &now.groups[2].lines[0];
    assert_eq!(ben.session, "ben");
    assert_eq!(ben.status, "Waiting for its person");
    // Its real dot: the blue of a turn that ended.
    assert_eq!(ben.tone, crate::style::Tone::Wait);
    // It counts in neither "need you" nor "your turn".
    assert_eq!(now.summary, "1 your turn · 1 working");
    let pills: Vec<(&str, u32)> = now
        .pills
        .iter()
        .map(|p| (p.label.as_str(), p.count))
        .collect();
    assert_eq!(
        pills,
        [
            ("All", 3),
            ("Needs you", 0),
            ("Your turn", 1),
            ("Working", 1),
            ("Their turn", 1),
            ("Quiet", 0),
        ]
    );
    // In Agents now and the menu it keeps its dot and its own word.
    let agents = m.shell_props().agents;
    let line = agents
        .people
        .iter()
        .flat_map(|p| &p.lines)
        .find(|l| l.session == "ben")
        .unwrap();
    assert_eq!(line.meta, "Ben · Claude Code · Waiting for its person");
    assert_eq!(line.tone, crate::style::Tone::Wait);
    let menu = m.menu(T0);
    let row = menu
        .rows
        .iter()
        .find(|r| r.action == crate::menu::MenuAction::OpenWork("ben".into()))
        .unwrap();
    assert_eq!(row.section, crate::menu::MenuSection::TheirTurn);
    assert_eq!(row.tone, Some(crate::style::Tone::Wait));
    assert!(row.detail.starts_with("Ben · "), "{}", row.detail);
    assert!(
        m.rows()
            .iter()
            .all(|r| r.person.is_none() || r.style.word != "Your turn")
    );

    m.update(Msg::SetSessionsFilter(Filter::TheirTurn));
    assert_eq!(order(&m), ["ben"]);
}

#[test]
fn without_a_teammate_waiting_or_stopped_there_is_no_their_turn_pill() {
    let m = connected(&[("working", "w"), ("waiting", "y")]);
    assert!(
        m.now_props(T0)
            .pills
            .iter()
            .all(|p| p.filter != Filter::TheirTurn)
    );
}

#[test]
fn the_number_beside_sessions_is_the_screens_need_you() {
    let mut m = team(&[
        S("stopped", "mine", "Ana", None),
        S("quiet", "ben-held", "Ben", Some(true)),
        S("stopped", "ben-not", "Ben", Some(false)),
        S("waiting", "chloe", "Chloe", None),
    ]);
    let needs = m.now_props(T0).pills[1].count;
    assert_eq!(needs, 2);
    assert_eq!(m.shell_props().needs_you, needs);
    assert_eq!(m.needs_you_parts(), (2, 0));
    // A person filter changes the pills, not the number beside Sessions.
    m.update(Msg::FilterPerson(Some(Whose::Mine)));
    assert_eq!(m.now_props(T0).pills[1].count, 1);
    assert_eq!(m.shell_props().needs_you, 2);
}
