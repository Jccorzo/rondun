//! Big files on Files: each state of a file's row, Get, Free and Cancel and their refusals, the
//! machine's transfers on the clock, adding a file, the setting "Auto-download project files up to",
//! and a list from an older core that sends no `stored`.

use super::*;
use crate::files::FileRowProps;
use crate::media::StoredProps;
use serde_json::{Value, json};

const PROJECT: &str = "9a0e0000-0000-4000-8000-000000000001";
const HERO: &str = "f11e0000-0000-4000-8000-000000000003";

/// The project as the core lists it, with `not_here` files not on this machine.
fn projects(not_here: i64) -> Value {
    let mut p = testkit::example("local.project.ok");
    p.as_object_mut().unwrap().remove("server_time");
    p["counts"] = json!({"files": 2, "pending": 0, "held_back": 0, "conflicts": 0, "refused": 0, "incoming": 0, "not_here": not_here});
    json!({"server_time": T0.0, "projects": [p]})
}

/// A file as the core's example for `state` (`here`, `not_here`, `coming`, `going`, `sending`).
fn big(state: &str) -> Value {
    let mut f = testkit::example(&format!("local.file.{state}"));
    f.as_object_mut().unwrap().remove("server_time");
    f
}

/// The project's files: the text example and `files`.
fn files(more: &[Value]) -> Value {
    let mut l = testkit::example("local.project_files");
    let text = l["files"][0].clone();
    let mut list = vec![text];
    list.extend(more.iter().cloned());
    l["files"] = list.into();
    l
}

/// A model with project shop open, its files as given.
fn opened(list: Value, not_here: i64) -> AppModel {
    let mut m = connected(&[]);
    let out = m.update(Msg::FilesChanged {
        project: api::ProjectId::new(PROJECT),
        now: T0,
    });
    answer(
        &mut m,
        &ask_for(&out, "/local/projects"),
        projects(not_here),
    );
    let out = m.update(Msg::OpenProject {
        project: api::ProjectId::new(PROJECT),
        now: T0,
    });
    for a in asks(&out) {
        if a.path.ends_with("/files") {
            answer(&mut m, &a, list.clone());
        }
    }
    m
}

fn row(m: &AppModel, path: &str) -> FileRowProps {
    m.files_props(m.now)
        .open
        .expect("the project is open")
        .tree
        .into_iter()
        .filter_map(|r| r.file)
        .find(|f| f.path == path)
        .unwrap_or_else(|| panic!("no row {path}"))
}

fn stored(m: &AppModel) -> StoredProps {
    row(m, "design/hero.png").stored.expect("stored")
}

/// The actions shown, as `(label, may be pressed, why not)`.
fn actions(s: &StoredProps) -> Vec<(String, bool, Option<String>)> {
    s.actions
        .iter()
        .map(|a| (a.label.clone(), a.enabled, a.reason.clone()))
        .collect()
}

fn press(m: &mut AppModel, action: &str) -> Vec<Out> {
    let msg = crate::props::Action::PresenceAct(PROJECT.into(), HERO.into(), action.into())
        .msg(m.now, String::new)
        .expect("a message");
    m.update(msg)
}

fn refused(m: &mut AppModel, a: &Ask, status: u16, message: &str) -> Vec<Out> {
    let mut e = testkit::example("error.stale");
    e["error"]["code"] = "wrong_state".into();
    e["error"]["message"] = message.into();
    e["current"] = Value::Null;
    m.update(Msg::Answer {
        id: a.id,
        status,
        body: e,
        now: T0,
    })
}

#[test]
fn each_state_of_a_big_file_says_where_it_is_and_what_may_be_done() {
    let m = opened(files(&[big("not_here")]), 1);
    let s = stored(&m);
    assert_eq!(s.kind.as_deref(), Some("Picture"));
    assert_eq!(row(&m, "design/hero.png").size, "38 MiB");
    assert_eq!(s.presence.as_deref(), Some("Not on this machine"));
    assert!(!s.here);
    assert_eq!(
        actions(&s),
        [
            ("Get".into(), true, None),
            (
                "Free".into(),
                false,
                Some("It isn't on this machine.".into())
            ),
            (
                "Cancel".into(),
                false,
                Some("It isn't being fetched.".into())
            ),
        ]
    );
    assert_eq!(
        s.facts.as_deref(),
        Some("Picture, image/png, 6000 × 4000 pixels, 38 MiB.")
    );

    let s = stored(&opened(files(&[big("here")]), 0));
    assert_eq!(s.presence.as_deref(), Some("On this machine"));
    assert!(s.here);
    assert_eq!(actions(&s)[1], ("Free".into(), true, None));

    let s = stored(&opened(files(&[big("coming")]), 0));
    assert_eq!(s.presence.as_deref(), Some("Coming to this machine"));
    let t = s.transfer.clone().expect("its transfer");
    assert_eq!(
        (t.direction.as_str(), t.line.as_str()),
        ("Getting", "12 MiB of 38 MiB")
    );
    assert!((t.fraction - 12.0 / 38.0).abs() < 0.01);
    assert_eq!(actions(&s)[2], ("Cancel".into(), true, None));

    let s = stored(&opened(files(&[big("going")]), 0));
    assert_eq!(s.presence.as_deref(), Some("Being freed"));
    assert!(actions(&s).iter().all(|(_, may, _)| !may));

    let s = stored(&opened(files(&[big("sending")]), 0));
    let t = s.transfer.clone().expect("its transfer");
    assert_eq!(
        (t.direction.as_str(), t.line.as_str()),
        ("Sending", "24 MiB of 38 MiB")
    );
    assert_eq!(
        actions(&s)[1].2.as_deref(),
        Some(rules::project_presence::UNSENT_NOT_FREED)
    );
}

#[test]
fn a_file_in_the_database_has_its_kind_and_no_presence() {
    let m = opened(files(&[]), 0);
    let s = row(&m, "notes/rollout.md").stored.expect("stored");
    assert_eq!(s.kind.as_deref(), Some("Text"));
    assert!(s.text && s.here);
    assert_eq!(s.presence, None);
    assert!(s.actions.is_empty());
    assert_eq!(s.facts, None);
}

#[test]
fn a_list_from_an_older_core_is_drawn_as_before() {
    let mut l = files(&[big("not_here")]);
    for f in l["files"].as_array_mut().unwrap() {
        f.as_object_mut().unwrap().remove("stored");
    }
    let m = opened(l, 0);
    let r = row(&m, "design/hero.png");
    assert_eq!(r.stored, None);
    assert_eq!(r.size, "38 MiB");
    assert!(
        m.files_props(m.now)
            .open
            .unwrap()
            .project
            .not_here
            .is_none()
    );
}

#[test]
fn a_picture_shows_the_preview_the_core_keeps_and_none_without_one() {
    let m = opened(files(&[big("here")]), 0);
    assert_eq!(
        stored(&m).preview.as_deref(),
        Some(
            "/Users/ana/Library/Caches/rondun/previews/e1e00000-0000-4000-8000-000000000103.large.jpg"
        )
    );
    assert!(stored(&m).picture);
    let mut f = big("here");
    f["stored"].as_object_mut().unwrap().remove("preview_path");
    f["stored"]["preview"] = "waiting".into();
    let m = opened(files(&[f]), 0);
    assert_eq!(stored(&m).preview, None);
}

#[test]
fn the_projects_line_counts_files_not_on_this_machine() {
    let m = opened(files(&[big("not_here")]), 3);
    let p = m.files_props(m.now);
    assert_eq!(
        p.projects[0].not_here.as_deref(),
        Some("3 not on this machine")
    );
    let m = opened(files(&[]), 0);
    assert_eq!(m.files_props(m.now).projects[0].not_here, None);
}

#[test]
fn get_puts_the_answer_in_the_row_and_reads_the_transfers() {
    let mut m = opened(files(&[big("not_here")]), 1);
    let out = press(&mut m, "get");
    let a = ask_for(&out, &format!("/files/{HERO}/get"));
    assert_eq!(a.method, api::Method::Post);
    // While it waits, the buttons of this file take no press.
    assert!(stored(&m).actions.iter().all(|b| !b.enabled));
    assert!(stored(&m).actions[0].busy);
    assert!(asks(&press(&mut m, "get")).is_empty());

    let out = answer(&mut m, &a, testkit::example("local.file.coming"));
    let s = stored(&m);
    assert_eq!(s.presence.as_deref(), Some("Coming to this machine"));
    assert_eq!(s.said, None);
    assert_eq!(actions(&s)[2], ("Cancel".into(), true, None));
    ask_for(&out, "/local/transfers");
    ask_for(&out, "/local/projects");
}

#[test]
fn free_and_cancel_go_to_their_routes_and_a_refusal_is_said() {
    let mut m = opened(files(&[big("here")]), 0);
    let out = press(&mut m, "free");
    let a = ask_for(&out, &format!("/files/{HERO}/free"));
    answer(&mut m, &a, testkit::example("local.file.not_here"));
    assert_eq!(stored(&m).presence.as_deref(), Some("Not on this machine"));

    let mut m = opened(files(&[big("here")]), 0);
    let out = press(&mut m, "free");
    let a = ask_for(&out, &format!("/files/{HERO}/free"));
    refused(&mut m, &a, 400, rules::project_presence::UNSENT_NOT_FREED);
    let s = stored(&m);
    assert_eq!(s.presence.as_deref(), Some("On this machine"));
    assert_eq!(
        s.said,
        Some(format!(
            "{} Nothing was changed.",
            rules::project_presence::UNSENT_NOT_FREED
        ))
    );
    assert!(actions(&s)[1].1, "Free may be pressed again");

    let mut m = opened(files(&[big("coming")]), 0);
    let out = press(&mut m, "cancel");
    let a = ask_for(&out, &format!("/files/{HERO}/cancel"));
    answer(&mut m, &a, testkit::example("local.file.not_here"));
    assert_eq!(stored(&m).transfer, None);
}

#[test]
fn the_transfers_are_read_on_the_clock_only_while_one_runs() {
    let mut m = opened(files(&[big("here")]), 0);
    // The first read, when the core answered, found none.
    let out = m.update(Msg::Tick {
        now: Millis(T0.0 + 60_000),
    });
    assert_eq!(asks_ending(&out, "/local/transfers"), 0);

    let mut m = opened(files(&[big("coming")]), 0);
    let out = m.update(Msg::Tick {
        now: Millis(T0.0 + 60_000),
    });
    let a = ask_for(&out, "/local/transfers");
    answer(&mut m, &a, testkit::example("local.transfers"));
    let p = m.files_props(m.now);
    assert_eq!(p.transfers.len(), 2);
    assert_eq!(p.transfers[1].direction, "Sending");
    assert_eq!(p.transfers[1].line, "24 MiB of 38 MiB");
    // Not again before the calm pace is over.
    let out = m.update(Msg::Tick {
        now: Millis(T0.0 + 61_000),
    });
    assert_eq!(asks_ending(&out, "/local/transfers"), 0);
}

#[test]
fn a_transfer_that_ended_reads_the_projects_again() {
    let mut m = opened(files(&[big("coming")]), 0);
    let out = m.update(Msg::Tick {
        now: Millis(T0.0 + 60_000),
    });
    answer(
        &mut m,
        &ask_for(&out, "/local/transfers"),
        testkit::example("local.transfers"),
    );
    let out = m.update(Msg::Tick {
        now: Millis(T0.0 + 120_000),
    });
    let out = answer(
        &mut m,
        &ask_for(&out, "/local/transfers"),
        json!({"server_time": T0.0, "transfers": []}),
    );
    ask_for(&out, "/local/projects");
    assert!(m.files_props(m.now).transfers.is_empty());
}

#[test]
fn a_file_added_from_this_machine_is_put_by_its_name_and_a_refusal_is_said() {
    let mut m = opened(files(&[]), 0);
    let out = m.update(Msg::PutProjectFiles {
        paths: vec!["/Users/ana/Desktop/hero.png".into()],
        now: T0,
    });
    let a = ask_for(&out, "/files/put");
    assert_eq!(
        a.body,
        Some(testkit::example("local.file_put")).map(|mut b| {
            b["path"] = "hero.png".into();
            b
        })
    );
    assert_eq!(
        m.files_props(m.now).open.unwrap().add.adding.as_deref(),
        Some("Adding hero.png…")
    );
    let mut put = testkit::example("local.file.sending");
    put["path"] = "hero.png".into();
    answer(&mut m, &a, put);
    assert_eq!(
        row(&m, "hero.png")
            .stored
            .unwrap()
            .transfer
            .unwrap()
            .direction,
        "Sending"
    );
    assert_eq!(m.files_props(m.now).open.unwrap().add.adding, None);

    let out = m.update(Msg::PickProjectFile);
    assert!(out.contains(&Out::PickFile));
    let out = m.update(Msg::ProjectFilePicked(Some("/tmp/big.mov".into())));
    let a = ask_for(&out, "/files/put");
    refused(&mut m, &a, 413, "This file is over 5 GiB.");
    assert_eq!(
        m.files_props(m.now).open.unwrap().add.said.as_deref(),
        Some("big.mov wasn't added: This file is over 5 GiB.")
    );
}

#[test]
fn fetch_by_itself_offers_the_choices_within_the_cores_bounds_and_sends_the_version_seen() {
    let mut m = connected(&[]);
    let out = m.update(Msg::Show {
        section: crate::app::Section::Settings,
        now: T0,
    });
    let a = ask_for(&out, "/local/files/settings");
    let mut s = testkit::example("local.files_settings");
    s["fetch_up_to_max"] = (1_i64 << 30).into();
    s["fetch_up_to"] = (50 * 1_048_576_i64).into();
    answer(&mut m, &a, s);
    let p = m.settings_props(T0).fetch_up_to.expect("the setting");
    assert_eq!(p.title, "Auto-download project files up to");
    let choices: Vec<(&str, bool)> = p
        .choices
        .iter()
        .map(|c| (c.label.as_str(), c.selected))
        .collect();
    assert_eq!(
        choices,
        [
            ("1.0 MiB", false),
            ("25 MiB", false),
            ("50 MiB", true),
            ("100 MiB", false),
            ("1.0 GiB", false)
        ]
    );
    assert!(p.enabled);

    let out = m.update(Msg::SetFetchUpTo {
        bytes: 104_857_600,
        now: T0,
    });
    let a = ask_for(&out, "/local/files/settings");
    assert_eq!(a.method, api::Method::Put);
    assert_eq!(
        a.body,
        Some(testkit::example("local.files_settings_change"))
    );
    assert!(!m.settings_props(T0).fetch_up_to.unwrap().enabled);

    // Another version than the one seen: read again, and say so.
    let out = refused(&mut m, &a, 409, "These settings changed.");
    let again = ask_for(&out, "/local/files/settings");
    assert_eq!(again.method, api::Method::Get);
    let p = m.settings_props(T0).fetch_up_to.unwrap();
    assert_eq!(p.said.as_deref(), Some("These settings changed."));
    assert!(p.enabled);
    let mut fresh = testkit::example("local.files_settings");
    fresh["version"] = 2.into();
    answer(&mut m, &again, fresh);
    let out = m.update(Msg::SetFetchUpTo {
        bytes: 1_048_576,
        now: T0,
    });
    assert_eq!(
        ask_for(&out, "/local/files/settings").body.unwrap()["seen_version"],
        2
    );
}

#[test]
fn a_file_that_isnt_text_is_never_read_as_a_plan() {
    let mut m = opened(files(&[big("here")]), 0);
    let out = m.update(Msg::OpenFileHistory {
        project: api::ProjectId::new(PROJECT),
        file: api::ProjectFileId::new(HERO),
        now: T0,
    });
    let file = big("here");
    answer(
        &mut m,
        &ask_for(&out, "/content"),
        json!({"server_time": T0.0, "file": file, "text": "- [x] one\n- [ ] two\n", "size": 20, "truncated": false, "binary": false}),
    );
    let h = m.files_props(m.now).open.unwrap().history.unwrap();
    assert!(!h.is_plan);
    assert_eq!(h.plan_progress, None);
}

/// The not-here example as another kind, with no preview.
fn without_preview(kind: &str, media_type: &str) -> Value {
    let mut f = big("not_here");
    f["stored"]["kind"] = kind.into();
    f["stored"]["media_type"] = media_type.into();
    f["stored"]["facts"] = json!({});
    f["stored"]["preview"] = if kind == "picture" { "waiting" } else { "none" }.into();
    f["stored"].as_object_mut().unwrap().remove("preview_path");
    f
}

#[test]
fn a_file_without_a_preview_shows_its_kinds_picture() {
    for (kind, media_type, icon) in [
        ("video", "video/mp4", "kind-video"),
        ("sound", "audio/mpeg", "kind-sound"),
        ("pdf", "application/pdf", "kind-pdf"),
        ("archive", "application/zip", "kind-archive"),
        ("other", "application/octet-stream", "kind-other"),
        ("picture", "image/png", "kind-picture"),
        (
            "a-kind-from-a-newer-core",
            "application/x-new",
            "kind-other",
        ),
    ] {
        let m = opened(files(&[without_preview(kind, media_type)]), 1);
        let s = stored(&m);
        assert_eq!(s.preview, None, "{kind}");
        assert_eq!(s.icon, icon, "{kind}");
    }
    let m = opened(files(&[big("not_here")]), 1);
    assert_eq!(
        stored(&m).icon,
        "kind-picture",
        "a preview that can't be read falls back to it"
    );
}
