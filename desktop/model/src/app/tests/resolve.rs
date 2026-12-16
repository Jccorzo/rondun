//! The card of two versions on Sessions: its answers and their words, held for the undo, then
//! sent; undone; a 409; the number keys; and the answers turned off while the team server can't
//! take them.

use super::*;
use crate::props::NowProps;
use crate::sessions::{CardProps, SessionsKey};
use crate::undo::UNDO_FOR;
use serde_json::{Value, json};

const PROJECT: &str = "9a0e0000-0000-4000-8000-000000000001";
const COPY: &str = "c09e0000-0000-4000-8000-000000000001";
const CARD: &str = "file-two_versions-9a0e0000-0000-4000-8000-000000000001-notes/rollout.md";

fn now(m: &AppModel) -> NowProps {
    m.now_props(m.now)
}

fn card(m: &AppModel) -> Option<CardProps> {
    now(m)
        .groups
        .into_iter()
        .flat_map(|g| g.cards)
        .find(|c| c.id == CARD)
}

fn labels(c: &CardProps) -> Vec<(String, String, bool)> {
    c.answers
        .iter()
        .map(|a| (a.key.clone(), a.label.clone(), a.enabled))
        .collect()
}

fn press(m: &mut AppModel, label: &str) -> Vec<Out> {
    let c = card(m).expect("the card");
    let a = c
        .answers
        .into_iter()
        .find(|a| a.label == label)
        .unwrap_or_else(|| panic!("no {label}"));
    let msg = a.action.msg(m.now, String::new).expect("a message");
    m.update(msg)
}

/// The project as the core lists it: in team Acme, one file with two versions.
fn projects() -> Value {
    let mut p = testkit::example("local.project.ok");
    p.as_object_mut().unwrap().remove("server_time");
    p["counts"] = json!({"files": 2, "pending": 0, "held_back": 0, "conflicts": 1, "refused": 0, "incoming": 0});
    json!({"server_time": T0.0, "projects": [p]})
}

/// The project's files: `notes/rollout.md` and, while `copy` is set, its conflict copy with
/// these answers.
/// An answer as the core offers it: its word, whether it is allowed, and why not.
type Offered<'a> = (&'a str, bool, Option<&'a str>);

fn files(copy: Option<(bool, &[Offered])>) -> Value {
    let mut l = testkit::example("local.project_files");
    let mut file = l["files"][0].clone();
    file["word"] = "synced".into();
    let mut list = vec![file.clone()];
    if let Some((made_here, answers)) = copy {
        let mut c = file;
        c["id"] = COPY.into();
        c["path"] = "notes/rollout (conflict, ana, 2026-12-16).md".into();
        c["conflict_of"] = "notes/rollout.md".into();
        c["copy"] = json!({
            "original": "f11e0000-0000-4000-8000-000000000001",
            "made_here": made_here,
            "answers": answers
                .iter()
                .map(|(a, allowed, reason)| json!({"answer": a, "allowed": allowed, "reason": reason}))
                .collect::<Vec<_>>(),
        });
        list.push(c);
    }
    l["files"] = list.into();
    l
}

const ALL: &[Offered] = &[
    ("use_copy", true, None),
    ("keep_file", true, None),
    ("keep_both", true, None),
];

/// A connected model whose core lists the project and its two versions.
fn with_two_versions(made_here: bool, answers: &[Offered]) -> AppModel {
    let mut m = connected(&[("working", "w")]);
    let out = m.update(Msg::FilesChanged {
        project: api::ProjectId::new("any"),
        now: T0,
    });
    let out = answer(&mut m, &ask_for(&out, "/local/projects"), projects());
    answer(
        &mut m,
        &ask_for(&out, &format!("/projects/{PROJECT}/files")),
        files(Some((made_here, answers))),
    );
    assert!(card(&m).is_some(), "the card: {:?}", now(&m).groups);
    m.update(Msg::SelectCard(CARD.into()));
    m
}

#[test]
fn a_copy_made_here_says_mine_and_theirs_and_each_has_a_key() {
    let m = with_two_versions(true, ALL);
    let c = card(&m).unwrap();
    assert_eq!(
        labels(&c),
        [
            ("1".into(), "Keep mine".into(), true),
            ("2".into(), "Keep theirs".into(), true),
            ("3".into(), "Keep both".into(), true),
            ("4".into(), "Show both in the folder".into(), true),
            ("5".into(), "Open the project".into(), true),
        ]
    );
    assert!(c.text.contains("yours from this computer"), "{}", c.text);
    assert_eq!(c.note, None);
}

#[test]
fn a_copy_made_elsewhere_has_the_plain_words() {
    let m = with_two_versions(false, ALL);
    let c = card(&m).unwrap();
    let words: Vec<_> = labels(&c).into_iter().map(|(_, l, _)| l).take(3).collect();
    assert_eq!(words, ["Use the copy", "Keep the file", "Keep both"]);
    assert!(!c.text.contains("yours"), "{}", c.text);
}

#[test]
fn an_answer_is_held_then_sent_and_the_card_leaves_once_the_files_say_so() {
    let mut m = with_two_versions(true, ALL);
    let out = press(&mut m, "Keep mine");
    assert!(
        asks(&out).iter().all(|a| !a.path.ends_with("/resolve")),
        "nothing is sent yet: {out:?}"
    );
    assert!(card(&m).is_none(), "the card leaves at once");
    assert_eq!(
        now(&m).undo.unwrap().text,
        "Keeping your version of notes/rollout.md"
    );
    let out = m.update(Msg::Tick {
        now: T0 + UNDO_FOR - Millis(1),
    });
    assert!(asks(&out).iter().all(|a| !a.path.ends_with("/resolve")));
    let out = m.update(Msg::Tick { now: T0 + UNDO_FOR });
    let ask = ask_for(&out, &format!("/projects/{PROJECT}/files/{COPY}/resolve"));
    assert_eq!(ask.body, Some(json!({"answer": "use_copy"})));
    assert!(now(&m).undo.is_none());
    assert!(card(&m).is_none(), "busy: the card stays out");
    // The core did it, and the screen reads again; the card stays out until the files come.
    let mut view = files(None)["files"][0].clone();
    view["word"] = "synced".into();
    let after = answer(&mut m, &ask, json!({"server_time": T0.0, "view": view}));
    answer(&mut m, &ask_for(&after, "/local/projects"), projects());
    assert!(card(&m).is_none());
    answer(
        &mut m,
        &ask_for(&after, &format!("/projects/{PROJECT}/files")),
        files(None),
    );
    assert!(card(&m).is_none(), "the copy is gone");
    assert!(!m.files.resolve_busy(
        &api::ProjectId::new(PROJECT),
        &api::ProjectFileId::new(COPY)
    ));
}

#[test]
fn undo_sends_nothing_and_the_card_is_back() {
    let mut m = with_two_versions(false, ALL);
    press(&mut m, "Keep the file");
    assert_eq!(
        now(&m).undo.unwrap().text,
        "Keeping notes/rollout.md and deleting its copy"
    );
    let out = m.update(Msg::Undo {
        now: T0 + Millis(2_000),
    });
    assert!(asks(&out).is_empty());
    assert!(card(&m).is_some());
    let out = m.update(Msg::Tick {
        now: T0 + UNDO_FOR + Millis(1_000),
    });
    assert!(asks(&out).iter().all(|a| !a.path.ends_with("/resolve")));
}

#[test]
fn a_409_brings_the_card_back_with_a_line() {
    let mut m = with_two_versions(true, ALL);
    press(&mut m, "Keep both");
    let out = m.update(Msg::Tick { now: T0 + UNDO_FOR });
    let ask = ask_for(&out, "/resolve");
    assert_eq!(ask.body, Some(json!({"answer": "keep_both"})));
    let after = m.update(Msg::Answer {
        id: ask.id,
        status: 409,
        body: testkit::example("error.stale"),
        now: T0,
    });
    answer(&mut m, &ask_for(&after, "/local/projects"), projects());
    answer(
        &mut m,
        &ask_for(&after, &format!("/projects/{PROJECT}/files")),
        files(Some((true, ALL))),
    );
    let c = card(&m).expect("both are still there");
    assert_eq!(
        c.note.as_deref(),
        Some(
            "notes/rollout.md or its copy changed meanwhile, so nothing was done. Look at both again."
        )
    );
    // It can be answered again.
    press(&mut m, "Keep both");
    assert!(card(&m).is_none());
}

#[test]
fn a_number_key_holds_the_answer_of_the_selected_card() {
    let mut m = with_two_versions(true, ALL);
    let out = m.update(Msg::SessionsKey {
        key: SessionsKey::Number(3),
        typing: false,
        now: T0,
    });
    assert!(asks(&out).iter().all(|a| !a.path.ends_with("/resolve")));
    assert_eq!(
        now(&m).undo.unwrap().text,
        "Keeping both versions of notes/rollout.md"
    );
    assert!(card(&m).is_none());
}

#[test]
fn an_answer_the_core_doesnt_offer_is_off_with_its_reason() {
    let mut m = with_two_versions(
        true,
        &[
            (
                "use_copy",
                false,
                Some("The copy has an edit that isn't sent yet."),
            ),
            (
                "keep_file",
                false,
                Some("The copy has an edit that isn't sent yet."),
            ),
            ("keep_both", true, None),
        ],
    );
    let c = card(&m).unwrap();
    let on: Vec<_> = labels(&c).into_iter().map(|(_, _, e)| e).take(3).collect();
    assert_eq!(on, [false, false, true]);
    assert_eq!(
        c.note.as_deref(),
        Some("The copy has an edit that isn't sent yet.")
    );
    // A key on an answer that is off does nothing.
    m.update(Msg::SessionsKey {
        key: SessionsKey::Number(1),
        typing: false,
        now: T0,
    });
    assert!(card(&m).is_some());
    assert!(now(&m).undo.is_none());
}

#[test]
fn signed_out_or_with_no_answer_from_the_team_server_both_stay() {
    let mut m = with_two_versions(true, ALL);
    account_read(&mut m, api::local::AccountAnswer::SignedOut);
    let c = card(&m).unwrap();
    let on: Vec<_> = labels(&c).into_iter().map(|(_, _, e)| e).collect();
    assert_eq!(on, [false, false, false, true, true], "showing still works");
    assert_eq!(
        c.note.as_deref(),
        Some("Sign in to the team to choose. Until then both stay.")
    );
    account_read(
        &mut m,
        api::local::AccountAnswer::NoAnswer {
            server: "https://sync.example.com".into(),
            why: "timed out".into(),
        },
    );
    assert_eq!(
        card(&m).unwrap().note.as_deref(),
        Some("The team server isn't answering. Until it does, both stay.")
    );
    // A held answer isn't taken while the server can't take it.
    m.update(Msg::SessionsKey {
        key: SessionsKey::Number(3),
        typing: false,
        now: T0,
    });
    assert!(now(&m).undo.is_none());
}
