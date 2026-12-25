//! Files: the list of projects, what needs the person, the buttons, and Now's grouping by
//! project (07-project-files.md, 10.2 and 11.8).

use super::*;
use crate::files::NeedKind;
use serde_json::{Value, json};

const REPO: &str = "0b8e3c3e-5d1a-4f2e-9b7a-1c2d3e4f5a60";

/// One project as the core sends it: the example for `state` (`ok`, `missing`,
/// `many_missing`), with its id, name and repositories set.
fn project(id: &str, name: &str, repos: &[&str], state: &str) -> Value {
    let mut p = testkit::example(&format!("local.project.{state}"));
    p.as_object_mut().unwrap().remove("server_time");
    p["project"] = json!({"id": id, "name": name});
    p["folder"] = format!("/Users/ana/rondun/projects/{name}").into();
    p["repositories"] = repos
        .iter()
        .map(|r| json!({"id": r, "name": format!("repo-{r}"), "home": "team"}))
        .collect();
    p["counts"] = json!({"files": 3, "pending": 0, "held_back": 0, "conflicts": 0, "refused": 0, "incoming": 0});
    p["stopped"] = Value::Null;
    p
}

fn projects(list: &[Value]) -> Value {
    json!({"server_time": T0.0, "projects": list})
}

/// A file list of `project` holding the example's files.
fn files_of(project: &str, paths: &[(&str, &str)]) -> Value {
    let mut l = testkit::example("local.project_files");
    let one = l["files"][0].clone();
    l["project"]["id"] = project.into();
    l["files"] = paths
        .iter()
        .enumerate()
        .map(|(i, (path, word))| {
            let mut f = one.clone();
            f["id"] = format!("f-{i}").into();
            f["path"] = (*path).into();
            f["word"] = (*word).into();
            f["changed_at"] = (T0.0 - 1000 * i as i64).into();
            f
        })
        .collect();
    l
}

/// A connected model whose core lists `list` as its projects.
fn with_projects(words: &[(&str, &str)], list: &[Value]) -> AppModel {
    let mut m = connected(words);
    let out = m.update(Msg::FilesChanged {
        project: api::ProjectId::new("any"),
        now: T0,
    });
    let out = answer(&mut m, &ask_for(&out, "/local/projects"), projects(list));
    // The file lists the screen wants are read with empty answers.
    for a in asks(&out) {
        answer(&mut m, &a, files_of("x", &[]));
    }
    m
}

fn files_props(m: &AppModel) -> crate::files::FilesProps {
    m.files_props(T0)
}

/// The status bar says "Synced" only when a project is in a team and nothing stopped.
#[test]
fn the_status_bar_never_says_synced_when_nothing_is_sent() {
    let mut team = project("p1", "storefront", &[REPO], "ok");
    team["team"] = "t1".into();
    let m = with_projects(&[], std::slice::from_ref(&team));
    assert_eq!(m.shell_props().files_status, "Synced");

    let mut local = project("p2", "notes", &[], "ok");
    local["team"] = Value::Null;
    let m = with_projects(&[], &[local]);
    assert_eq!(m.shell_props().files_status, "Local");

    team["stopped"] = json!({"code": "over_limit", "message": "the team is over its limit"});
    let m = with_projects(&[], &[team]);
    assert_eq!(m.shell_props().files_status, "Sync stopped");
}

#[test]
fn file_warnings_follow_the_selected_workspace() {
    let mut healthy = project("p1", "storefront", &[], "ok");
    healthy["team"] = "t1".into();
    let mut stopped = project("p2", "catalog", &[], "ok");
    stopped["team"] = "t2".into();
    stopped["stopped"] = json!({"code": "over_limit", "message": "project full"});
    let mut local = project("p3", "notes", &[], "ok");
    local["team"] = Value::Null;
    local["home"] = "machine".into();
    let mut m = with_projects(&[], &[healthy, stopped, local]);

    m.update(Msg::SelectTeam(Some(api::TeamId::new("t1"))));
    assert!(files_props(&m).needs.is_empty());
    assert_eq!(m.shell_props().files_status, "Synced");

    m.update(Msg::SelectTeam(Some(api::TeamId::new("t2"))));
    assert_eq!(files_props(&m).needs[0].project, "p2");
    assert_eq!(m.shell_props().files_status, "Sync stopped");

    m.update(Msg::SelectLocalWorkspace);
    assert!(files_props(&m).needs.is_empty());
    assert_eq!(m.shell_props().files_status, "Local");

    m.update(Msg::SelectTeam(None));
    assert_eq!(files_props(&m).needs[0].project, "p2");
    assert_eq!(m.shell_props().files_status, "Sync stopped");
}

#[test]
fn a_session_names_its_projects_name() {
    let m = with_projects(
        &[("working", "a"), ("waiting", "b")],
        &[project("p1", "storefront", &[REPO], "ok")],
    );
    let now = m.now_props(T0);
    let metas: Vec<String> = now
        .groups
        .iter()
        .flat_map(|g| {
            g.cards
                .iter()
                .map(|c| c.meta.clone())
                .chain(g.lines.iter().map(|l| l.meta.clone()))
        })
        .collect();
    assert_eq!(metas.len(), 2);
    assert!(
        metas.iter().all(|m| m.contains("storefront")),
        "the project's name, not the repository's: {metas:?}"
    );
}

#[test]
fn rows_that_need_a_decision_come_first() {
    let mut m = with_projects(
        &[],
        &[
            project("p1", "alpha", &[], "ok"),
            project("p2", "zulu", &[], "missing"),
        ],
    );
    let p = files_props(&m);
    let names: Vec<_> = p.projects.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(
        names,
        ["zulu", "alpha"],
        "the project that needs a decision first"
    );
    assert_eq!(
        p.needs[0].text,
        "The folder of project zulu isn't where it was."
    );
    assert_eq!(
        p.needs[0]
            .choices
            .iter()
            .map(|(_, l)| l.as_str())
            .collect::<Vec<_>>(),
        ["Put the files back", "Yes, they are deleted"]
    );
    // Now has one row on top for it, and so does the menu.
    assert!(
        m.now_props(T0)
            .files_need
            .is_some_and(|n| n.contains("zulu"))
    );

    // One tree keeps the file order and marks every unsynced file.
    let out = m.update(Msg::OpenProject {
        project: api::ProjectId::new("p1"),
        now: T0,
    });
    answer(
        &mut m,
        &ask_for(&out, "/projects/p1/files"),
        files_of(
            "p1",
            &[
                ("a-synced.md", "synced"),
                ("b-pending.md", "pending"),
                ("c-conflict.md", "conflict"),
                ("d-held.md", "held_back"),
            ],
        ),
    );
    let open = files_props(&m).open.expect("the project is open");
    let rows: Vec<_> = open
        .tree
        .iter()
        .filter_map(|r| r.file.as_ref())
        .map(|f| (f.path.as_str(), f.needs_attention))
        .collect();
    assert_eq!(
        rows,
        [
            ("a-synced.md", false),
            ("b-pending.md", true),
            ("c-conflict.md", true),
            ("d-held.md", true)
        ]
    );
    // The conflict is named on top too, with the file to show.
    let p = files_props(&m);
    let conflict = p
        .needs
        .iter()
        .find(|n| n.text == "c-conflict.md: two versions were kept.")
        .expect("the conflict needs the person");
    assert_eq!(
        conflict.reveal.as_deref(),
        Some("/Users/ana/rondun/projects/alpha/c-conflict.md")
    );
}

#[test]
fn an_older_file_list_is_dropped() {
    let mut m = with_projects(&[], &[project("p1", "shop", &[], "ok")]);
    let first = m.update(Msg::OpenProject {
        project: api::ProjectId::new("p1"),
        now: T0,
    });
    let second = m.update(Msg::FilesChanged {
        project: api::ProjectId::new("p1"),
        now: T0,
    });
    answer(
        &mut m,
        &ask_for(&second, "/projects/p1/files"),
        files_of("p1", &[("new.md", "pending")]),
    );
    answer(
        &mut m,
        &ask_for(&first, "/projects/p1/files"),
        files_of("p1", &[("old.md", "synced")]),
    );
    let open = files_props(&m).open.unwrap();
    let paths: Vec<_> = open
        .tree
        .iter()
        .filter_map(|r| r.file.as_ref())
        .map(|f| f.path.as_str())
        .collect();
    assert_eq!(paths, ["new.md"]);
}

#[test]
fn a_folder_button_stays_busy_until_the_core_answers() {
    let mut m = with_projects(&[], &[project("p1", "shop", &[], "missing")]);
    let busy = |m: &AppModel| files_props(m).needs[0].busy;
    // A poll was on its way before the press.
    let poll = m.update(Msg::FilesChanged {
        project: api::ProjectId::new("p1"),
        now: T0,
    });
    let press = m.update(Msg::FolderDecision {
        project: api::ProjectId::new("p1"),
        choice: FolderChoice::PutBack,
        now: T0,
    });
    let sent = ask_for(&press, "/projects/p1/folder");
    assert_eq!(
        sent.body,
        Some(json!({"decision": "put_back", "seen": "missing"}))
    );
    assert!(busy(&m));
    // A second press while busy sends nothing.
    assert!(
        asks(&m.update(Msg::FolderDecision {
            project: api::ProjectId::new("p1"),
            choice: FolderChoice::PutBack,
            now: T0,
        }))
        .is_empty()
    );
    // The poll's answer, read before the decision, settles nothing.
    answer(
        &mut m,
        &ask_for(&poll, "/local/projects"),
        projects(&[project("p1", "shop", &[], "missing")]),
    );
    assert!(busy(&m));
    // The core answers: the button stays busy until its new state is read and shown.
    let after = answer(&mut m, &sent, testkit::example("local.project.ok"));
    assert!(busy(&m));
    assert_eq!(
        files_props(&m).needs[0].text,
        "The folder of project shop isn't where it was.",
        "nothing the core didn't say yet"
    );
    answer(
        &mut m,
        &ask_for(&after, "/local/projects"),
        projects(&[project("p1", "shop", &[], "ok")]),
    );
    let p = files_props(&m);
    assert!(p.needs.is_empty(), "{:?}", p.needs);
    assert_eq!(p.projects[0].sentence, "Up to date");
}

#[test]
fn a_409_on_a_folder_decision_reads_again_and_says_so() {
    let mut m = with_projects(&[], &[project("p1", "shop", &[], "missing")]);
    let press = m.update(Msg::FolderDecision {
        project: api::ProjectId::new("p1"),
        choice: FolderChoice::DeleteThem,
        now: T0,
    });
    let after = m.update(Msg::Answer {
        id: ask_for(&press, "/folder").id,
        status: 409,
        body: testkit::example("error.stale"),
        now: T0,
    });
    // The disk came back meanwhile: the core says many files are gone now.
    answer(
        &mut m,
        &ask_for(&after, "/local/projects"),
        projects(&[project("p1", "shop", &[], "many_missing")]),
    );
    let n = &files_props(&m).needs[0];
    assert!(!n.busy);
    assert!(n.text.contains("are gone from the folder"), "{}", n.text);
    assert!(
        n.said
            .as_deref()
            .is_some_and(|s| s.contains("while you looked")),
        "{:?}",
        n.said
    );
}

#[test]
fn a_project_only_on_this_machine_has_no_switch() {
    let team = project("p1", "alpha", &[], "ok");
    let mut mine = testkit::example("local.project.share_offer");
    mine.as_object_mut().unwrap().remove("server_time");
    mine["project"] = json!({"id": "p2", "name": "beta"});
    let m = with_projects(&[], &[team, mine]);
    let row = |name: &str| {
        files_props(&m)
            .projects
            .into_iter()
            .find(|p| p.name == name)
            .unwrap()
    };
    assert!(row("alpha").has_follow);
    assert!(
        !row("beta").has_follow,
        "the core allows neither follow action"
    );
    assert_eq!(row("beta").sentence, "Only on this machine");
}

#[test]
fn only_the_switch_that_failed_goes_back() {
    let mut m = with_projects(
        &[],
        &[
            project("p1", "alpha", &[], "ok"),
            project("p2", "beta", &[], "ok"),
        ],
    );
    let follow = |m: &AppModel, name: &str| {
        files_props(m)
            .projects
            .into_iter()
            .find(|p| p.name == name)
            .unwrap()
    };
    let a = m.update(Msg::SetFollow {
        project: api::ProjectId::new("p1"),
        follow: Follow::Off,
        now: T0,
    });
    let b = m.update(Msg::SetFollow {
        project: api::ProjectId::new("p2"),
        follow: Follow::Off,
        now: T0,
    });
    assert!(!follow(&m, "alpha").follow && !follow(&m, "beta").follow);
    assert!(follow(&m, "alpha").follow_busy && follow(&m, "beta").follow_busy);
    let mut off = project("p1", "alpha", &[], "ok");
    off["follow"] = "off".into();
    let read_a = answer(&mut m, &ask_for(&a, "/p1/follow"), off.clone());
    let read_b = m.update(Msg::Answer {
        id: ask_for(&b, "/p2/follow").id,
        status: 400,
        body: testkit::example("error.bad_input"),
        now: T0,
    });
    // Two reads were asked; the newer answers for both.
    let _ = read_a;
    answer(
        &mut m,
        &ask_for(&read_b, "/local/projects"),
        projects(&[off, project("p2", "beta", &[], "ok")]),
    );
    let (alpha, beta) = (follow(&m, "alpha"), follow(&m, "beta"));
    assert!(!alpha.follow && !alpha.follow_busy && alpha.follow_said.is_none());
    assert!(beta.follow, "back to what the core says");
    assert!(!beta.follow_busy);
    assert!(
        beta.follow_said
            .is_some_and(|s| s.contains("Nothing was changed"))
    );
}

#[test]
fn a_restore_waits_for_the_new_history_and_never_says_more_than_the_core() {
    let mut m = with_projects(&[], &[project("p1", "shop", &[], "ok")]);
    let out = m.update(Msg::OpenProject {
        project: api::ProjectId::new("p1"),
        now: T0,
    });
    answer(
        &mut m,
        &ask_for(&out, "/files"),
        files_of("p1", &[("notes.md", "synced")]),
    );
    let out = m.update(Msg::OpenFileHistory {
        project: api::ProjectId::new("p1"),
        file: api::ProjectFileId::new("f-0"),
        now: T0,
    });
    answer(
        &mut m,
        &ask_for(&out, "/f-0/versions"),
        testkit::example("local.file_versions"),
    );
    let history = |m: &AppModel| files_props(m).open.unwrap().history.unwrap();
    let h = history(&m);
    assert!(!h.versions[0].can_restore, "the newest is what is on disk");
    assert!(h.versions[1].can_restore);
    assert_eq!(h.versions[1].from, "written by an agent");
    let press = m.update(Msg::RestoreVersion {
        project: api::ProjectId::new("p1"),
        file: api::ProjectFileId::new("f-0"),
        n: 2,
        now: T0,
    });
    let sent = ask_for(&press, "/f-0/restore");
    assert_eq!(sent.body.as_ref().unwrap()["n"], 2);
    assert!(history(&m).versions[1].busy);
    // The disk moved on: 409. The history is read again and the screen says so.
    let after = m.update(Msg::Answer {
        id: sent.id,
        status: 409,
        body: testkit::example("error.stale"),
        now: T0,
    });
    assert!(history(&m).versions[1].busy);
    answer(
        &mut m,
        &ask_for(&after, "/f-0/versions"),
        testkit::example("local.file_versions"),
    );
    let h = history(&m);
    assert!(!h.versions[1].busy);
    assert!(h.said.is_some_and(|s| s.contains("while you looked")));
}

#[test]
fn a_files_event_reads_the_projects_and_that_list_again() {
    let mut m = with_projects(&[], &[project("p1", "shop", &[], "ok")]);
    m.update(Msg::OpenProject {
        project: api::ProjectId::new("p1"),
        now: T0,
    });
    let out = m.update(Msg::FilesChanged {
        project: api::ProjectId::new("p1"),
        now: T0,
    });
    ask_for(&out, "/local/projects");
    ask_for(&out, "/projects/p1/files");
}

#[test]
fn a_session_with_a_saved_plan_shows_it_and_continue_says_the_plan_moves() {
    let mut m = with_projects(
        &[("stopped", "s1")],
        &[project("p1", "shop", &[REPO], "ok")],
    );
    let out = m.update(Msg::OpenWork {
        session: SessionId::new("s1"),
    });
    let mut list = files_of("p1", &[("personal/plans/2026-12-13-s1.md", "synced")]);
    list["files"][0]["plan_of"] = "s1".into();
    answer(&mut m, &ask_for(&out, "/projects/p1/files"), list);
    let w = match m.screen_props(T0) {
        crate::props::ScreenProps::Work(w) => w,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        w.plan,
        Some((
            "personal/plans/2026-12-13-s1.md".to_owned(),
            "/Users/ana/rondun/projects/shop/personal/plans/2026-12-13-s1.md".to_owned()
        ))
    );
    assert!(w.cont.gets.iter().any(|g| g == "The plan"));
}

#[test]
fn many_files_gone_names_them_and_a_held_back_file_says_why() {
    let mut p = project("p1", "shop", &[], "many_missing");
    p["counts"]["held_back"] = 1.into();
    let mut m = connected(&[]);
    let out = m.update(Msg::FilesChanged {
        project: api::ProjectId::new("p1"),
        now: T0,
    });
    let out = answer(&mut m, &ask_for(&out, "/local/projects"), projects(&[p]));
    let mut list = files_of("p1", &[("deploy.sh", "held_back")]);
    list["files"][0]["held"] = "secret".into();
    answer(&mut m, &ask_for(&out, "/projects/p1/files"), list);
    let needs = files_props(&m).needs;
    assert_eq!(needs.len(), 2, "{needs:?}");
    assert!(needs[0].text.starts_with("14 of 14 files of project shop"));
    assert_eq!(needs[0].names, ["notes/rollout.md", "scripts/deploy.sh"]);
    assert_eq!(needs[1].text, "deploy.sh wasn't sent: it holds a secret.");
    assert_eq!(
        m.files.needs().iter().filter(|n| n.kind.decides()).count(),
        1
    );
    assert_eq!(needs[1].tone, crate::style::Tone::Warn);
    let _ = NeedKind::HeldBack;
}

#[test]
fn a_press_the_core_never_answered_doesnt_claim_nothing_changed() {
    let mut m = with_projects(&[], &[project("p1", "shop", &[], "missing")]);
    m.update(Msg::FolderDecision {
        project: api::ProjectId::new("p1"),
        choice: FolderChoice::PutBack,
        now: T0,
    });
    m.update(Msg::Disconnected { now: T0 });
    let n = &files_props(&m).needs[0];
    assert!(!n.busy, "no button stays busy forever");
    let said = n.said.clone().expect("it says what is known");
    assert!(!said.contains("Nothing was changed"), "{said}");
    assert!(said.contains("may have"), "{said}");
}

#[test]
fn a_list_asked_while_the_core_was_away_is_read_again_when_it_is_back() {
    let mut m = with_projects(&[], &[project("p1", "shop", &[], "ok")]);
    m.update(Msg::Disconnected { now: T0 });
    // Opened while the core is away: the request goes nowhere.
    m.update(Msg::OpenProject {
        project: api::ProjectId::new("p1"),
        now: T0,
    });
    let out = m.update(Msg::Connected {
        core_version: "0.1.0".into(),
        compatible: true,
        now: T0,
    });
    let mut sent = out.clone();
    sent.extend(answer(
        &mut m,
        &ask_for(&out, "/local/projects"),
        projects(&[project("p1", "shop", &[], "ok")]),
    ));
    answer(
        &mut m,
        &ask_for(&sent, "/projects/p1/files"),
        files_of("p1", &[("back.md", "synced")]),
    );
    let open = files_props(&m).open.unwrap();
    assert_eq!(open.tree[0].full_path, "back.md");
}

#[test]
fn a_change_while_the_projects_are_being_read_reads_them_once_more() {
    let mut m = with_projects(&[], &[project("p1", "shop", &[], "ok")]);
    let first = m.update(Msg::FilesChanged {
        project: api::ProjectId::new("p1"),
        now: T0,
    });
    let first = ask_for(&first, "/local/projects");
    // Two more changes while that read is out: the core may have answered before them.
    for _ in 0..2 {
        let out = m.update(Msg::FilesChanged {
            project: api::ProjectId::new("p1"),
            now: T0,
        });
        assert!(
            out.iter()
                .all(|o| !format!("{o:?}").contains("/local/projects")),
            "one read at a time: {out:?}"
        );
    }
    let out = answer(
        &mut m,
        &first,
        projects(&[project("p1", "shop", &[], "ok")]),
    );
    let again = ask_for(&out, "/local/projects");
    let out = answer(
        &mut m,
        &again,
        projects(&[project("p1", "shop", &[], "missing")]),
    );
    assert!(
        out.iter()
            .all(|o| !format!("{o:?}").contains("/local/projects")),
        "and only once: {out:?}"
    );
    assert_eq!(files_props(&m).projects[0].sentence, "Folder not found");
}

#[test]
fn a_secret_held_back_says_which_kind() {
    let mut p = project("p1", "shop", &[], "ok");
    p["counts"]["held_back"] = 1.into();
    let mut m = connected(&[]);
    let out = m.update(Msg::FilesChanged {
        project: api::ProjectId::new("p1"),
        now: T0,
    });
    let out = answer(&mut m, &ask_for(&out, "/local/projects"), projects(&[p]));
    let mut list = files_of("p1", &[("deploy.sh", "held_back")]);
    list["files"][0]["held"] = "secret".into();
    list["files"][0]["secret"] = "an AWS access key".into();
    answer(&mut m, &ask_for(&out, "/projects/p1/files"), list);
    assert_eq!(
        files_props(&m).needs[0].text,
        "deploy.sh wasn't sent: it holds an AWS access key."
    );
}

#[test]
fn the_share_offer_names_the_team_and_shares_there_once_the_core_says_so() {
    let only_here = |share: bool| {
        let mut p = project("p1", "shop", &["r1"], "ok");
        p["home"] = "machine".into();
        p["team"] = Value::Null;
        if share {
            p["share_to"] = json!({"id": "t1", "name": "Acme"});
        }
        p
    };
    // The core decides whether there is an offer: no `share_to`, no offer.
    let m = with_projects(&[], &[only_here(false)]);
    assert!(files_props(&m).needs.is_empty());

    let mut m = with_projects(&[], &[only_here(true)]);
    let n = &files_props(&m).needs[0];
    assert!(n.text.contains("Acme"), "{}", n.text);
    assert_eq!(n.share, Some(("t1".into(), "Share with Acme".into())));
    // Held for the undo, as on Sessions: nothing is sent yet, the offer leaves, and the line
    // says so on Projects too.
    let out = m.update(Msg::HoldShare {
        project: api::ProjectId::new("p1"),
        team: api::TeamId::new("t1"),
        now: T0,
    });
    assert!(asks(&out).iter().all(|a| !a.path.ends_with("/share")));
    assert!(files_props(&m).needs.is_empty());
    assert_eq!(files_props(&m).undo.unwrap().text, "Sharing shop with Acme");
    let out = m.update(Msg::Tick {
        now: T0 + crate::undo::UNDO_FOR,
    });
    let ask = ask_for(&out, "/local/projects/p1/share");
    assert_eq!(ask.body, Some(json!({"team": "t1"})));
    assert!(files_props(&m).undo.is_none());
    assert!(files_props(&m).needs.is_empty(), "on its way: still out");
    // Pressed again while it is on its way: nothing more is sent.
    let again = m.update(Msg::HoldShare {
        project: api::ProjectId::new("p1"),
        team: api::TeamId::new("t1"),
        now: T0 + crate::undo::UNDO_FOR,
    });
    let again = m
        .update(Msg::Tick {
            now: T0 + crate::undo::UNDO_FOR + crate::undo::UNDO_FOR,
        })
        .into_iter()
        .chain(again)
        .collect::<Vec<_>>();
    assert!(asks(&again).iter().all(|a| !a.path.ends_with("/share")));
    let mut shared = only_here(false);
    shared["home"] = "team".into();
    shared["team"] = "t1".into();
    let out = answer(&mut m, &ask, json!({"server_time": T0.0}));
    assert!(
        files_props(&m).needs.is_empty(),
        "out until the new list is read"
    );
    answer(
        &mut m,
        &ask_for(&out, "/local/projects"),
        projects(&[shared]),
    );
    assert!(files_props(&m).needs.is_empty());
}

/// An opened project shows what needs the person in it, not what another project needs. The list
/// of projects shows it all.
#[test]
fn an_opened_project_shows_only_its_own_needs() {
    let offered = |id: &str, name: &str, repository: &str| {
        let mut p = project(id, name, &[repository], "ok");
        p["home"] = "machine".into();
        p["team"] = Value::Null;
        p["share_to"] = json!({"id": "t1", "name": "Acme"});
        p
    };
    let calm = project("p3", "notes", &["r3"], "ok");
    let list = [
        offered("p1", "shop", "r1"),
        offered("p2", "storefront", "r2"),
        calm,
    ];
    let mut m = with_projects(&[], &list);
    let needing = |m: &AppModel| -> Vec<String> {
        let needs = files_props(m).needs;
        needs.into_iter().map(|n| n.project).collect()
    };
    let open = |m: &mut AppModel, id: &str| {
        m.update(Msg::OpenProject {
            project: api::ProjectId::new(id),
            now: T0,
        });
        assert_eq!(files_props(m).open.expect("it is open").project.id, id);
    };
    assert_eq!(needing(&m), ["p1", "p2"]);
    open(&mut m, "p2");
    assert_eq!(needing(&m), ["p2"]);
    open(&mut m, "p3");
    assert!(needing(&m).is_empty());
}

/// The team has the repository of files that are only here in another project: the offer says
/// which files, and where a share brings them.
#[test]
fn files_left_out_of_the_teams_project_are_offered_with_their_folder() {
    let mut p = project("p1", "shop", &[], "ok");
    p["home"] = "machine".into();
    p["team"] = Value::Null;
    p["share_to"] = json!({"id": "t1", "name": "Acme"});
    p["repository_now_in"] = json!({"id": "p2", "name": "Shop web"});
    let folder = p["folder"].as_str().unwrap().to_owned();
    let m = with_projects(&[], &[p]);
    let props = files_props(&m);
    let offer = &props.needs[0];
    assert_eq!(
        offer.text,
        format!(
            "The files in {folder} are only on this computer. Their repository is in project Shop \
             web of team Acme now. Sharing moves them there."
        )
    );
    assert_eq!(offer.share, Some(("t1".into(), "Share with Acme".into())));
}

/// The team has the project again, and files in it were saved while it was only here: one offer
/// for all of them, not a line for each.
#[test]
fn files_that_wait_for_a_yes_are_one_offer() {
    let mut p = project("p1", "shop", &["r1"], "ok");
    p["counts"]["held_back"] = 2.into();
    p["share_to"] = json!({"id": "t1", "name": "Acme"});
    let mut m = connected(&[]);
    let out = m.update(Msg::FilesChanged {
        project: api::ProjectId::new("p1"),
        now: T0,
    });
    let out = answer(&mut m, &ask_for(&out, "/local/projects"), projects(&[p]));
    let mut list = files_of("p1", &[("a.md", "held_back"), ("b.md", "held_back")]);
    for n in 0..2 {
        list["files"][n]["held"] = "not_shared".into();
    }
    answer(&mut m, &ask_for(&out, "/projects/p1/files"), list);
    let props = files_props(&m);
    let texts: Vec<&str> = props.needs.iter().map(|n| n.text.as_str()).collect();
    assert_eq!(
        texts,
        [
            "Some changes in project shop wait for your yes. Team Acme doesn't have them. Sharing \
          sends them."
        ]
    );
    let share = Some(("t1".into(), "Share with Acme".into()));
    assert_eq!(props.needs[0].share, share);
}

/// A repository left its team ("Keep local only") and its project is the team's still: the
/// repository's line and the project say that nothing goes there without a yes, before something
/// waits and after. With another repository of the project in the team, the files go on.
#[test]
fn a_repository_that_left_says_what_becomes_of_its_projects_files() {
    let mut p = project("p1", "shop", &["r1", "r2"], "ok");
    p["team"] = "t1".into();
    p["team_name"] = "Acme".into();
    p["sending"] = "by_itself".into();
    p["repositories"][0]["home"] = "machine".into();
    p["repositories"][1]["team"] = "t1".into();
    p["repository_details"] = json!([]);
    let lines = |p: &Value| -> Vec<Option<String>> {
        let m = with_projects(&[], std::slice::from_ref(p));
        let row = files_props(&m).projects.remove(0);
        row.repo_details.into_iter().map(|r| r.files).collect()
    };
    let goes = "Its project shop stays in team Acme, with repo-r2: what is saved in it still goes \
                there.";
    assert_eq!(lines(&p), [Some(goes.to_owned()), None]);

    p["repositories"].as_array_mut().unwrap().pop();
    p["sending"] = "asks_first".into();
    let waits = "Its project shop stays in team Acme. What is saved or deleted in it on this \
                 computer waits for your yes.";
    assert_eq!(lines(&p), [Some(waits.to_owned())]);
    let m = with_projects(&[], std::slice::from_ref(&p));
    let props = files_props(&m);
    assert_eq!(props.projects[0].sentence, "Sends only with your yes");
    assert!(props.needs.is_empty(), "nothing waits yet");

    p["counts"]["held_back"] = 2.into();
    p["share_to"] = json!({"id": "t1", "name": "Acme"});
    let m = with_projects(&[], std::slice::from_ref(&p));
    assert_eq!(
        files_props(&m).needs[0].text,
        "The repository of project shop left team Acme. What is saved or deleted in the project on \
         this computer waits for your yes. Sharing sends it, and what comes later."
    );
}

#[test]
fn a_project_that_is_looked_up_says_so() {
    let mut p = project("p1", "shop", &["r1"], "ok");
    p["home"] = "machine".into();
    p["team"] = Value::Null;
    let link = |p: &mut Value, link: &str| {
        p["repository_details"] = json!([{
            "id": "r1", "name": "shop", "home": "machine", "is_git": true, "link": link
        }]);
    };
    let sentence = |p: &Value| {
        let m = with_projects(&[], std::slice::from_ref(p));
        files_props(&m).projects[0].sentence.clone()
    };
    link(&mut p, "looked_up");
    assert_eq!(sentence(&p), "Looking for its project");
    link(&mut p, "here");
    assert_eq!(sentence(&p), "Only on this machine");
}

#[test]
fn a_share_held_on_projects_is_undone_with_the_button_or_the_key() {
    let mut p = project("p1", "shop", &["r1"], "ok");
    p["home"] = "machine".into();
    p["team"] = Value::Null;
    p["share_to"] = json!({"id": "t1", "name": "Acme"});
    let mut m = with_projects(&[], &[p]);
    m.update(Msg::Show {
        section: Section::Files,
        now: T0,
    });
    for undo in [
        Msg::Undo { now: T0 },
        Msg::SessionsKey {
            key: crate::sessions::SessionsKey::Undo,
            typing: false,
            now: T0,
        },
    ] {
        m.update(Msg::HoldShare {
            project: api::ProjectId::new("p1"),
            team: api::TeamId::new("t1"),
            now: T0,
        });
        assert!(files_props(&m).undo.is_some());
        let out = m.update(undo);
        assert!(asks(&out).is_empty());
        assert!(files_props(&m).undo.is_none());
        assert_eq!(files_props(&m).needs.len(), 1, "the offer is back");
        let out = m.update(Msg::Tick {
            now: T0 + crate::undo::UNDO_FOR,
        });
        assert!(asks(&out).iter().all(|a| !a.path.ends_with("/share")));
    }
    // Typing in a field, Cmd+Z is the field's own.
    m.update(Msg::HoldShare {
        project: api::ProjectId::new("p1"),
        team: api::TeamId::new("t1"),
        now: T0,
    });
    m.update(Msg::SessionsKey {
        key: crate::sessions::SessionsKey::Undo,
        typing: true,
        now: T0,
    });
    assert!(files_props(&m).undo.is_some());
}

#[test]
fn a_shortcuts_read_only_file_needs_nobody() {
    let mut p = project("p1", "shop", &[], "ok");
    p["counts"]["held_back"] = 1.into();
    let mut m = connected(&[]);
    let out = m.update(Msg::FilesChanged {
        project: api::ProjectId::new("p1"),
        now: T0,
    });
    let out = answer(&mut m, &ask_for(&out, "/local/projects"), projects(&[p]));
    let mut list = files_of("p1", &[("design/logo.md", "held_back")]);
    list["files"][0]["held"] = "read_only".into();
    answer(&mut m, &ask_for(&out, "/projects/p1/files"), list);
    assert!(files_props(&m).needs.is_empty());
}

/// Two teams may each have a project called "web": they are two projects of the menu, and a
/// project is remembered by its id, so a new name or another team in the window's filter keeps
/// what the person closed.
#[test]
fn the_menu_tells_projects_apart_by_id_and_names_the_team_of_equal_names() {
    use crate::menu::ViewChange;
    let mut one = project("p1", "web", &[REPO], "ok");
    one["team"] = "t1".into();
    one["team_name"] = "Acme".into();
    let mut two = project("p2", "web", &["r2"], "ok");
    two["team"] = Value::Null;
    two["team_name"] = Value::Null;
    let mut m = with_projects(&[("working", "a")], &[one.clone(), two.clone()]);
    // The second repository's board.
    let mut board = m.boards.values().next().unwrap().data().unwrap().clone();
    board.repository.id = RepositoryId::new("r2");
    board.sessions[0].id = SessionId::new("b");
    board.sessions[0].last_event_at.0 -= 1;
    let load = Load::Idle.request(1, T0).answer(1, Ok(board), T0);
    m.boards.insert(RepositoryId::new("r2"), load);

    let shown = |m: &AppModel| -> Vec<(String, String)> {
        let projects = m.menu(T0).projects.into_iter();
        projects.map(|p| (p.id, p.name)).collect()
    };
    let pair = |id: &str, name: &str| (id.to_owned(), name.to_owned());
    assert_eq!(
        shown(&m),
        [pair("p1", "web · Acme"), pair("p2", "web · Local only")]
    );
    let rows = m.menu(T0).rows;
    let of = |id: &str| rows.iter().find(|r| r.session() == Some(id)).unwrap();
    assert_eq!(of("b").context.as_ref().unwrap().project_id, "p2");
    assert!(of("b").detail.contains("web · Local only"), "{:?}", of("b"));

    m.update(Msg::ChangeMenuView(ViewChange::Project {
        id: "p1".into(),
        open: false,
    }));
    m.workspace_filter = crate::app::WorkspaceFilter::LocalOnly;
    assert!(!m.menu(T0).view.is_open("p1") && m.menu(T0).view.is_open("p2"));

    // Renamed: the names are told apart by themselves, and p1 is still closed.
    one["project"]["name"] = "shop".into();
    let out = m.update(Msg::FilesChanged {
        project: api::ProjectId::new("p1"),
        now: T0,
    });
    answer(
        &mut m,
        &ask_for(&out, "/local/projects"),
        projects(&[one, two]),
    );
    assert_eq!(shown(&m), [pair("p1", "shop"), pair("p2", "web")]);
    assert!(!m.menu(T0).view.is_open("p1"));
}

#[test]
fn the_menu_says_when_project_files_need_you() {
    let m = with_projects(&[], &[project("p2", "zulu", &[], "missing")]);
    let menu = m.menu(T0);
    assert_eq!(menu.rows[0].text, "Project files need you");
    assert_eq!(menu.rows[0].action, crate::menu::MenuAction::OpenFiles);
    assert_eq!(menu.rows[1].text, "No agent is working");
}

#[test]
fn markdown_detection_fullscreen_and_format_toggle_work() {
    let mut m = with_projects(&[], &[project("p1", "shop", &[], "ok")]);
    let out = m.update(Msg::OpenProject {
        project: api::ProjectId::new("p1"),
        now: T0,
    });
    answer(
        &mut m,
        &ask_for(&out, "/files"),
        files_of(
            "p1",
            &[("notes/rollout.md", "synced"), ("scripts/run.sh", "synced")],
        ),
    );

    // Single click selects the Markdown file in the side inspector (Rendered by default).
    let out = m.update(Msg::OpenFileHistory {
        project: api::ProjectId::new("p1"),
        file: api::ProjectFileId::new("f-0"),
        now: T0,
    });
    assert!(!out.is_empty());
    let h = files_props(&m).open.unwrap().history.unwrap();
    assert!(h.content.is_markdown);
    assert_eq!(h.format, crate::files::ContentFormat::Rendered);
    assert!(!h.full_screen);

    // Clicking the already-selected row again keeps it open and does not re-fetch.
    let again = m.update(Msg::OpenFileHistory {
        project: api::ProjectId::new("p1"),
        file: api::ProjectFileId::new("f-0"),
        now: T0,
    });
    assert!(again.is_empty());
    assert!(files_props(&m).open.unwrap().history.is_some());

    // Double-clicking the already-selected file opens full screen without re-fetching.
    let fs = m.update(Msg::OpenFileFullScreen {
        project: api::ProjectId::new("p1"),
        file: api::ProjectFileId::new("f-0"),
        now: T0,
    });
    assert!(fs.is_empty());
    assert!(files_props(&m).open.unwrap().history.unwrap().full_screen);

    // Toggle Markdown Preview <-> Raw.
    m.update(Msg::SetContentFormat(crate::files::ContentFormat::Raw));
    assert_eq!(
        files_props(&m).open.unwrap().history.unwrap().format,
        crate::files::ContentFormat::Raw
    );
    m.update(Msg::SetContentFormat(crate::files::ContentFormat::Rendered));
    assert_eq!(
        files_props(&m).open.unwrap().history.unwrap().format,
        crate::files::ContentFormat::Rendered
    );

    // Esc (`DismissOverlay`) exits full screen while keeping the file selected in the inspector.
    m.update(Msg::DismissOverlay);
    let h = files_props(&m).open.unwrap().history.unwrap();
    assert!(!h.full_screen);
    assert_eq!(h.file, "f-0");

    // Double-clicking a different file opens it directly in full screen and loads its content.
    let fs2 = m.update(Msg::OpenFileFullScreen {
        project: api::ProjectId::new("p1"),
        file: api::ProjectFileId::new("f-1"),
        now: T0,
    });
    ask_for(&fs2, "/f-1/content");
    ask_for(&fs2, "/f-1/versions");
    let h2 = files_props(&m).open.unwrap().history.unwrap();
    assert_eq!(h2.file, "f-1");
    assert!(!h2.content.is_markdown);
    assert!(h2.full_screen);

    // Explicit exit full screen button.
    m.update(Msg::SetFileFullScreen(false));
    assert!(!files_props(&m).open.unwrap().history.unwrap().full_screen);
}

/// A model with project p1 open and its file f-0 open in the inspector, text and history shown.
fn with_open_file() -> AppModel {
    let mut m = with_projects(&[], &[project("p1", "shop", &[], "ok")]);
    let out = m.update(Msg::OpenProject {
        project: api::ProjectId::new("p1"),
        now: T0,
    });
    answer(
        &mut m,
        &ask_for(&out, "/files"),
        files_of("p1", &[("plans/rollout.md", "synced")]),
    );
    let out = m.update(Msg::OpenFileHistory {
        project: api::ProjectId::new("p1"),
        file: api::ProjectFileId::new("f-0"),
        now: T0,
    });
    answer(
        &mut m,
        &ask_for(&out, "/f-0/versions"),
        testkit::example("local.file_versions"),
    );
    answer(
        &mut m,
        &ask_for(&out, "/f-0/content"),
        content_of("- [ ] one"),
    );
    m
}

/// The text of file f-0, as the core answers a read of it.
fn content_of(text: &str) -> Value {
    json!({
        "server_time": T0.0,
        "file": files_of("p1", &[("plans/rollout.md", "synced")])["files"][0],
        "text": text,
        "size": text.len(),
    })
}

fn open_text(m: &AppModel) -> Option<String> {
    m.files
        .history
        .as_ref()
        .and_then(|h| h.content.data())
        .and_then(|c| c.text.clone())
}

/// The same files as in the list of plans, at any depth.
#[test]
fn an_open_file_is_a_plan_where_the_rules_say_so() {
    for (path, is_plan) in [
        ("plans/a.md", true),
        ("personal/plans/a.md", true),
        ("till/Plans/A.md", true),
        ("notes/a.md", false),
        ("plans/prices.csv", false),
    ] {
        let mut m = with_open_file();
        let out = m.update(Msg::FilesChanged {
            project: api::ProjectId::new("p1"),
            now: T0,
        });
        let mut versions = testkit::example("local.file_versions");
        versions["file"]["path"] = path.into();
        answer(&mut m, &ask_for(&out, "/f-0/versions"), versions);
        answer(&mut m, &ask_for(&out, "/f-0/content"), content_of("Text."));
        let open = m.files_props(T0).open.unwrap().history.unwrap();
        assert_eq!((open.path.as_str(), open.is_plan), (path, is_plan));
    }
}

#[test]
fn a_files_event_reads_the_open_files_text_again() {
    let mut m = with_open_file();
    assert_eq!(open_text(&m).as_deref(), Some("- [ ] one"));
    // An agent ticks the step; the core says the project's files changed.
    let out = m.update(Msg::FilesChanged {
        project: api::ProjectId::new("p1"),
        now: T0,
    });
    ask_for(&out, "/f-0/versions");
    let read = ask_for(&out, "/f-0/content");
    // The old text stays on screen until the new one arrives.
    assert_eq!(open_text(&m).as_deref(), Some("- [ ] one"));
    answer(&mut m, &read, content_of("- [x] one"));
    assert_eq!(open_text(&m).as_deref(), Some("- [x] one"));
    // Another project's change reads nothing of this file.
    let other = m.update(Msg::FilesChanged {
        project: api::ProjectId::new("p2"),
        now: T0,
    });
    assert!(asks(&other).iter().all(|a| !a.path.contains("/f-0/")));
}

#[test]
fn the_open_files_text_is_read_again_when_the_core_is_back() {
    let mut m = with_open_file();
    m.update(Msg::Disconnected { now: T0 });
    let out = m.update(Msg::Connected {
        core_version: "0.1.0".into(),
        compatible: true,
        now: T0,
    });
    ask_for(&out, "/f-0/versions");
    let read = ask_for(&out, "/f-0/content");
    answer(&mut m, &read, content_of("- [x] one"));
    assert_eq!(open_text(&m).as_deref(), Some("- [x] one"));
}

/// A repository the team knows by another id than this machine's: the links to its cloud keys
/// on the web, from the project and from Settings, use the team's id.
#[test]
fn the_link_to_a_repositorys_cloud_keys_uses_the_teams_id() {
    let mut p = project("p1", "shop", &["r1"], "ok");
    p["team"] = "t1".into();
    p["repository_details"] = json!([{
        "id": "r1", "team_repository": "team-r1", "name": "shop", "home": "team", "is_git": true
    }]);
    let mut m = with_projects(&[], &[p]);
    let me: api::requests::MeAnswer = serde_json::from_value(testkit::example("me")).unwrap();
    super::account_read(
        &mut m,
        api::local::AccountAnswer::SignedIn {
            server: "https://sync.example.com".into(),
            me,
        },
    );
    let props = files_props(&m);
    let repo = &props.projects[0].repo_details[0];
    assert_eq!(repo.id, "r1");
    assert_eq!(
        repo.cloud_keys_url.as_deref(),
        Some("https://sync.example.com/t/t1/r/team-r1/settings")
    );

    let mut list = testkit::example("local.repositories");
    list["repositories"][0]["repository"]["home"] = "team".into();
    list["repositories"][0]["repository"]["team"] = "t1".into();
    list["repositories"][0]["team"] = "t1".into();
    list["repositories"][0]["team_repository"] = "team-r1".into();
    let out = m.update(Msg::Tick {
        now: T0 + Millis(api::feed::POLL_EVERY_MS),
    });
    answer(&mut m, &ask_for(&out, "/local/repositories"), list);
    let s = m.settings_props(T0);
    assert_eq!(
        s.repos[0].cloud_keys_url.as_deref(),
        Some("https://sync.example.com/t/t1/r/team-r1/settings")
    );
    assert!(s.selected_repo.is_none());
    let repo = api::RepositoryId::new(s.repos[0].id.clone());
    let out = m.update(Msg::ToggleRepoAdvanced {
        repo: repo.clone(),
        now: T0,
    });
    ask_for(&out, "/teams/t1/repositories/team-r1/settings");
    assert!(m.settings_props(T0).selected_repo.unwrap().loading);
    assert!(
        m.update(Msg::ToggleRepoAdvanced { repo, now: T0 })
            .is_empty()
    );
    assert!(m.settings_props(T0).selected_repo.is_none());
}

/// A share or a join the team refused says why, in one line, where it was offered: the offer
/// on Projects, its card on Sessions, the repository's row of the project and of Settings.
#[test]
fn a_refused_share_or_join_says_why_where_it_was_offered() {
    let mut p = project("p1", "shop", &["r1"], "ok");
    p["home"] = "machine".into();
    p["team"] = Value::Null;
    p["share_to"] = json!({"id": "t1", "name": "Acme"});
    p["share_refused"] =
        json!({"code": "name_taken", "message": "Another project of this team has that name."});
    p["repository_details"] = json!([{
        "id": "r1", "name": "shop", "home": "machine", "is_git": true,
        "refused": {"code": "not_allowed", "message": "Only an owner adds a repository."}
    }]);
    let mut m = with_projects(&[], &[p]);
    let share_line = "Not shared: the team refused it. Another project of this team has that name.";
    let props = files_props(&m);
    assert_eq!(props.needs[0].said.as_deref(), Some(share_line));
    assert_eq!(
        props.projects[0].repo_details[0].refused.as_deref(),
        Some("Not shared: the team refused it. Only an owner adds a repository.")
    );
    let card = m
        .now_props(T0)
        .groups
        .into_iter()
        .flat_map(|g| g.cards)
        .find(|c| c.title == "Share project shop with Acme?")
        .expect("the offer's card");
    assert_eq!(card.note.as_deref(), Some(share_line));

    // Settings: the repository's row says why, and every team is offered.
    let mut list = testkit::example("local.repositories");
    list["repositories"][0]["refused"] =
        json!({"code": "not_allowed", "message": "Only an owner adds a repository."});
    let out = m.update(Msg::Tick {
        now: T0 + Millis(api::feed::POLL_EVERY_MS),
    });
    answer(&mut m, &ask_for(&out, "/local/repositories"), list);
    let mut me: api::requests::MeAnswer = serde_json::from_value(testkit::example("me")).unwrap();
    let first = me.teams[0].clone();
    me.teams = (1..=5)
        .map(|i| {
            let mut t = first.clone();
            t.id = api::TeamId::new(format!("t{i}"));
            t.name = format!("Team {i}");
            t
        })
        .collect();
    super::account_read(
        &mut m,
        api::local::AccountAnswer::SignedIn {
            server: "https://sync.example.com".into(),
            me,
        },
    );
    let s = m.settings_props(T0);
    assert_eq!(s.available_teams.len(), 5);
    assert_eq!(
        s.repos[0].refused.as_deref(),
        Some("Not shared: the team refused it. Only an owner adds a repository.")
    );
}

// ---- Freeing a project's space (07-project-files.md, 5.9) ----

/// A team project "p1" open, its files listed.
fn open_team_project(paths: &[(&str, &str)]) -> AppModel {
    let mut p = project("p1", "shop", &[REPO], "ok");
    p["team"] = "t1".into();
    let mut m = with_projects(&[], &[p]);
    let out = m.update(Msg::OpenProject {
        project: api::ProjectId::new("p1"),
        now: T0,
    });
    answer(
        &mut m,
        &ask_for(&out, "/projects/p1/files"),
        files_of("p1", paths),
    );
    m
}

/// The team server's deleted files of p1: `ids` with purge allowed, and "Empty deleted files"
/// allowed or refused with `reason`.
fn deleted_list(ids: &[(&str, &str)], empty: Result<(), &str>) -> Value {
    let mut l = testkit::example("project_files");
    l["project"]["id"] = "p1".into();
    l["project"]["seq"] = 42.into();
    l["project"]["actions"] = json!([match empty {
        Ok(()) => json!({"action": "empty_deleted", "allowed": true}),
        Err(r) => json!({"action": "empty_deleted", "allowed": false, "reason": r}),
    }]);
    let one = testkit::example("project_file.deleted");
    l["files"] = ids
        .iter()
        .map(|(id, path)| {
            let mut f = one.clone();
            f.as_object_mut().unwrap().remove("server_time");
            f["id"] = (*id).into();
            f["path"] = (*path).into();
            f["version"] = 3.into();
            f
        })
        .collect();
    l["more"] = false.into();
    l
}

fn space(m: &AppModel) -> crate::free_space::SpaceProps {
    files_props(m).open.expect("open").space
}

#[test]
fn deleted_files_are_read_from_the_team_server_and_one_is_deleted_permanently() {
    let mut m = open_team_project(&[("notes.md", "synced")]);
    let out = m.update(Msg::SetFilesViewMode(FilesViewMode::Deleted));
    let read = ask_for(&out, "/teams/t1/projects/p1/files?deleted=true");
    assert!(space(&m).deleted_loading);
    answer(
        &mut m,
        &read,
        deleted_list(&[("d1", "old.png"), ("d2", "big.mov")], Ok(())),
    );
    let s = space(&m);
    assert_eq!(
        s.deleted
            .iter()
            .map(|r| r.path.as_str())
            .collect::<Vec<_>>(),
        ["big.mov", "old.png"]
    );
    assert!(s.deleted.iter().all(|r| r.purge));
    assert_eq!(s.deleted_note, crate::free_space::DELETED_NOTE);
    let empty = s.empty_button.expect("an admin may empty");
    assert_eq!(
        (empty.label.as_str(), empty.enabled),
        ("Empty deleted files", true)
    );

    // "Delete permanently" asks first; Cancel sends nothing.
    m.update(Msg::AskPurgeFile(api::ProjectFileId::new("d1")));
    let confirm = space(&m).confirm.expect("asks first");
    assert_eq!(
        confirm.text,
        "Delete old.png permanently? It can't be restored after this."
    );
    assert_eq!(confirm.yes, "Delete permanently");
    m.update(Msg::CancelFreeSpace);
    assert!(space(&m).confirm.is_none());

    m.update(Msg::AskPurgeFile(api::ProjectFileId::new("d1")));
    let out = m.update(Msg::ConfirmFreeSpace);
    let sent = ask_for(&out, "/teams/t1/projects/p1/files/d1/purge");
    assert_eq!(sent.body, Some(json!({"seen_version": 3})));
    assert!(space(&m).busy);
    // A second yes while busy sends nothing.
    assert!(asks(&m.update(Msg::ConfirmFreeSpace)).is_empty());

    let mut purged = testkit::example("project_file_purged");
    purged["freed_bytes"] = 4300.into();
    let after = answer(&mut m, &sent, purged);
    assert!(space(&m).busy, "busy until the list read after it is shown");
    assert!(
        space(&m).said.is_none(),
        "nothing said the screen doesn't show yet"
    );
    answer(
        &mut m,
        &ask_for(&after, "/teams/t1/projects/p1/files?deleted=true"),
        deleted_list(&[("d2", "big.mov")], Ok(())),
    );
    let s = space(&m);
    assert!(!s.busy);
    assert_eq!(
        s.said.expect("said").text,
        "Deleted old.png permanently. 4.2 KiB freed."
    );
    assert_eq!(s.deleted.len(), 1);
}

#[test]
fn a_member_sees_empty_deleted_files_disabled_with_the_reason() {
    let mut m = open_team_project(&[]);
    let out = m.update(Msg::SetFilesViewMode(FilesViewMode::Deleted));
    answer(
        &mut m,
        &ask_for(&out, "files?deleted=true"),
        deleted_list(
            &[("d1", "old.png")],
            Err("Only an admin empties a project's deleted files."),
        ),
    );
    let empty = space(&m).empty_button.expect("shown, disabled");
    assert!(!empty.enabled);
    assert_eq!(
        empty.reason.as_deref(),
        Some("Only an admin empties a project's deleted files.")
    );
}

#[test]
fn emptying_the_deleted_files_sends_the_change_number_seen() {
    let mut m = open_team_project(&[]);
    let out = m.update(Msg::SetFilesViewMode(FilesViewMode::Deleted));
    answer(
        &mut m,
        &ask_for(&out, "files?deleted=true"),
        deleted_list(&[("d1", "old.png"), ("d2", "big.mov")], Ok(())),
    );
    m.update(Msg::AskEmptyDeleted);
    assert_eq!(
        space(&m).confirm.unwrap().text,
        "Delete all 2 deleted files permanently? Nobody can restore them after this. Their space is freed now. Files deleted after you opened this list stay, and so do other people's personal files."
    );
    let out = m.update(Msg::ConfirmFreeSpace);
    let sent = ask_for(&out, "/teams/t1/projects/p1/empty-deleted");
    assert_eq!(sent.body, Some(json!({"seen_seq": 42})));
    let mut emptied = testkit::example("project_emptied");
    emptied["files"] = 2.into();
    emptied["freed_bytes"] = 12.into();
    let after = answer(&mut m, &sent, emptied);
    answer(
        &mut m,
        &ask_for(&after, "files?deleted=true"),
        deleted_list(&[], Ok(())),
    );
    let s = space(&m);
    assert_eq!(
        s.said.unwrap().text,
        "Deleted 2 files permanently. 12 bytes freed."
    );
    assert_eq!(
        s.deleted_empty.as_deref(),
        Some(crate::free_space::NO_DELETED)
    );
}

#[test]
fn ticked_files_are_deleted_through_the_core_and_each_outcome_is_said() {
    let mut m = open_team_project(&[
        ("plans/a.md", "synced"),
        ("plans/b.md", "synced"),
        ("notes.md", "synced"),
    ]);
    // `files_of` names them f-0, f-1, f-2.
    m.update(Msg::ToggleFileSelected(api::ProjectFileId::new("f-0")));
    m.update(Msg::ToggleFileSelected(api::ProjectFileId::new("f-2")));
    assert_eq!(space(&m).selected, 2);
    m.update(Msg::AskDeleteSelected);
    let confirm = space(&m).confirm.unwrap();
    assert_eq!(
        confirm.text,
        "Delete 2 selected files? That is 2 files. They can be restored for 30 days. Deleting gives back their places among the 2,000 files; their space is freed only once they are deleted permanently, from Deleted."
    );
    assert_eq!(confirm.yes, "Delete 2 files");
    let out = m.update(Msg::ConfirmFreeSpace);
    let sent = ask_for(&out, "/local/projects/p1/files/delete");
    let seen = testkit::example("local.project_files")["files"][0]["seen"].clone();
    assert_eq!(
        sent.body,
        Some(json!({"files": [
            {"file": "f-0", "seen": seen},
            {"file": "f-2", "seen": seen},
        ]}))
    );
    let after = answer(
        &mut m,
        &sent,
        json!({"server_time": T0.0, "results": [
            {"id": "f-0", "file": testkit::example("local.project_files")["files"][0], "error": null},
            {"id": "f-2", "file": null, "error": {"error": {"code": "stale", "message": "This file changed since you saw it. It was not deleted."}}},
        ]}),
    );
    assert!(space(&m).busy);
    answer(
        &mut m,
        &ask_for(&after, "/local/projects/p1/files"),
        files_of("p1", &[("plans/b.md", "synced"), ("notes.md", "pending")]),
    );
    let s = space(&m);
    assert!(!s.busy);
    let said = s.said.unwrap();
    assert_eq!(
        said.text,
        "Deleted 1 file from the folder. They are sent to the team, and can be restored from Deleted for 30 days. 1 file not deleted:"
    );
    assert_eq!(
        said.refused,
        ["notes.md: This file changed since you saw it. It was not deleted."]
    );
}

#[test]
fn a_folder_is_deleted_with_every_file_in_it() {
    let mut m = open_team_project(&[
        ("plans/a.md", "synced"),
        ("plans/old/b.md", "synced"),
        ("plansx.md", "synced"),
    ]);
    let tree = files_props(&m).open.unwrap().tree;
    let plans = tree.iter().find(|r| r.full_path == "plans").unwrap();
    assert!(plans.is_folder && plans.deletable);
    m.update(Msg::AskDeleteFolder("plans".into()));
    assert!(
        space(&m)
            .confirm
            .unwrap()
            .text
            .starts_with("Delete the folder plans? That is 2 files.")
    );
    let out = m.update(Msg::ConfirmFreeSpace);
    let sent = ask_for(&out, "/files/delete");
    let ids: Vec<_> = sent.body.unwrap()["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["file"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(ids, ["f-0", "f-1"], "plansx.md isn't in the folder");
}

#[test]
fn old_versions_are_deleted_from_the_team_servers_newest() {
    let mut m = open_team_project(&[("plans/a.md", "synced")]);
    let out = m.update(Msg::OpenFileHistory {
        project: api::ProjectId::new("p1"),
        file: api::ProjectFileId::new("f-0"),
        now: T0,
    });
    let server = asks(&out)
        .into_iter()
        .find(|a| a.path.ends_with("/teams/t1/projects/p1/files/f-0/versions"))
        .expect("the team server's versions are read");
    let mut versions = testkit::example("project_file_versions");
    versions["file"]["id"] = "f-0".into();
    versions["file"]["path"] = "plans/a.md".into();
    answer(&mut m, &server, versions);
    let button = space(&m).purge_versions.expect("allowed");
    assert_eq!(button.label, "Delete old versions");
    m.update(Msg::AskPurgeVersions);
    assert_eq!(
        space(&m).confirm.unwrap().text,
        "Delete every version of plans/a.md but the newest (version 8)? They can't be shown or restored after this. Their space is freed now."
    );
    let out = m.update(Msg::ConfirmFreeSpace);
    let sent = ask_for(&out, "/teams/t1/projects/p1/files/f-0/purge-versions");
    assert_eq!(sent.body, Some(json!({"seen_version": 8})));
    // Refused: said once the versions are read again, nothing else rolled back.
    let after = m.update(Msg::Answer {
        id: sent.id,
        status: 409,
        body: json!({"error": {"code": "stale", "message": "It changed."}}),
        now: T0,
    });
    let again = asks(&after)
        .into_iter()
        .find(|a| a.path.ends_with("/teams/t1/projects/p1/files/f-0/versions"))
        .expect("read again");
    let mut versions = testkit::example("project_file_versions");
    versions["file"]["id"] = "f-0".into();
    answer(&mut m, &again, versions);
    assert_eq!(
        space(&m).said.unwrap().text,
        "plans/a.md changed since you read it. No version was deleted."
    );
}

#[test]
fn a_project_only_here_offers_no_deleted_files() {
    let mut local = project("p2", "notes", &[], "ok");
    local["team"] = Value::Null;
    let mut m = with_projects(&[], &[local]);
    let out = m.update(Msg::OpenProject {
        project: api::ProjectId::new("p2"),
        now: T0,
    });
    answer(
        &mut m,
        &ask_for(&out, "/projects/p2/files"),
        files_of("p2", &[]),
    );
    let out = m.update(Msg::SetFilesViewMode(FilesViewMode::Deleted));
    assert!(asks(&out).is_empty(), "nothing to ask the team server");
    assert!(!files_props(&m).open.unwrap().space.team);
}

#[test]
fn every_page_of_the_deleted_files_is_read_before_the_list_shows() {
    let mut m = open_team_project(&[]);
    let out = m.update(Msg::SetFilesViewMode(FilesViewMode::Deleted));
    let mut first = deleted_list(&[("d1", "a b.png")], Ok(()));
    first["more"] = true.into();
    let next = answer(&mut m, &ask_for(&out, "files?deleted=true"), first);
    let page = ask_for(&next, "files?deleted=true&after_path=a%20b.png");
    assert!(space(&m).deleted.is_empty(), "no half list on screen");
    answer(&mut m, &page, deleted_list(&[("d2", "z.png")], Ok(())));
    let paths: Vec<_> = space(&m).deleted.into_iter().map(|r| r.path).collect();
    assert_eq!(paths, ["a b.png", "z.png"]);
}

#[test]
fn github_link_shows_remote_repositories_and_ignores_an_older_list() {
    let mut p = project("p1", "shop", &[], "ok");
    p["team"] = "t1".into();
    let mut m = with_projects(&[], &[p]);
    let out = m.update(Msg::OpenProject {
        project: ProjectId::new("p1"),
        now: T0,
    });
    let list = ask_for(&out, "/teams/t1/projects");
    use crate::files::RepoPicker;
    m.update(Msg::SetRepoPicker(Some(RepoPicker::Local)));
    m.update(Msg::SetRepoQuery("shop".into()));
    m.update(Msg::DismissOverlay);
    assert!(m.files.repo_picker.is_none());
    assert!(m.files.repo_query.is_empty());
    m.update(Msg::SetRepoPicker(Some(RepoPicker::Github)));
    m.update(Msg::SetGithubAddress(
        "https://example.org/acme/shop".into(),
    ));
    assert!(m.update(Msg::LinkGithub).is_empty());
    assert!(files_props(&m).open.unwrap().github_error.is_some());
    m.update(Msg::SetGithubAddress("git@github.com:acme/shop.git".into()));
    let out = m.update(Msg::LinkGithub);
    let link = ask_for(&out, "/teams/t1/repositories/github:acme:shop/project");
    assert_eq!(link.body.as_ref().unwrap()["project"], "p1");
    assert!(m.update(Msg::LinkGithub).is_empty());
    let mut reply = json!({"server_time": T0.0, "shortcuts": [], "attached_now": false,
        "project": {"id":"p2","team":"t1","name":"old","state":"active","seq":1,
        "live_files":0,"stored_bytes":0,"max_files":100,"max_bytes":1000,"created_at":1,
        "actions":[],"repositories":[{"id":"r1","name":"acme/shop","home":"team"}]}});
    answer(&mut m, &link, reply.clone());
    assert_eq!(
        files_props(&m).open.unwrap().github_from.as_deref(),
        Some("old")
    );
    let mut switched = m.clone();
    switched.update(Msg::OpenPlanFile {
        project: ProjectId::new("p2"),
        file: api::ProjectFileId::new("f-0"),
        now: T0,
    });
    assert_eq!(m.files.repo_picker, Some(RepoPicker::Github));
    assert!(switched.files.repo_picker.is_none());
    assert!(switched.files.github.current.is_none());
    assert!(switched.files.github.address.is_empty());
    let out = m.update(Msg::LinkGithub);
    let confirmed = ask_for(&out, "/teams/t1/repositories/github:acme:shop/project");
    assert_eq!(confirmed.body.as_ref().unwrap()["seen"], "p2");
    reply["project"]["id"] = "p1".into();
    answer(&mut m, &confirmed, reply);
    answer(&mut m, &list, projects(&[]));
    let open = files_props(&m).open.unwrap();
    assert!(open.repo_picker.is_none());
    assert!(open.github_address.is_empty());
    assert_eq!(open.project.repo_details[0].name, "acme/shop");
}

#[test]
fn new_plan_only_lists_selects_and_writes_projects_in_this_workspace() {
    let mut other = project("other", "Other", &[], "ok");
    other["team"] = "t2".into();
    let mut own = project("own", "Own", &[], "ok");
    own["team"] = "t1".into();
    let mut m = with_projects(&[], &[other, own]);
    m.update(Msg::SelectTeam(Some(TeamId::new("t1"))));
    m.files.open = Some(ProjectId::new("other"));
    let open = Msg::OpenNewPlan {
        project: Some(ProjectId::new("other")),
        title: Some("Test".into()),
        now: T0,
    };
    m.update(open.clone());
    m.update(Msg::SetNewPlanProject(ProjectId::new("other")));
    let dialog = m.shell_props().new_plan.unwrap();
    assert_eq!(dialog.projects.len(), 1);
    assert_eq!(dialog.selected_project.as_deref(), Some("own"));
    assert!(dialog.can_submit);

    m.update(Msg::SelectTeam(Some(TeamId::new("empty"))));
    assert!(!m.plans_props(T0).has_projects);
    let dialog = m.shell_props().new_plan.unwrap();
    assert!(dialog.projects.is_empty());
    assert!(dialog.selected_project.is_none());
    assert!(dialog.launch_folder.is_none());
    assert!(!dialog.can_submit);
    for launch in [true, false] {
        assert!(asks(&m.update(Msg::CreateNewPlan { launch, now: T0 })).is_empty());
    }
    m.update(open);
    assert!(m.new_plan.project.is_none());
}

#[test]
fn project_plans_use_file_identity_and_keep_docs_and_plan_order_independent() {
    use crate::files::{FileOrder, ProjectTab};
    let mut m = with_projects(&[], &[project("p1", "shop", &[], "ok")]);
    let plan = |project: &str, id: &str, path: &str, title: &str, changed: i64| {
        json!({
            "project":{"id":project,"name":"shop"},"file":id,"path":path,"title":title,
            "visibility":"team","changed_at":changed,
            "summary":{"done":1,"pending":1,"in_progress":0,"dropped":0}
        })
    };
    m.plans = Load::Idle.answer(
        1,
        Ok(serde_json::from_value(json!({"server_time":T0.0,"plans":[
            plan("p1","f-0","plans/rollout.md","Alpha",100),
            plan("p1","f-1","plans/b.md","Zulu",200),
            plan("p2","f-2","plans/c.md","Other",300)
        ]}))
        .unwrap()),
        T0,
    );
    let out = m.update(Msg::OpenProject {
        project: ProjectId::new("p1"),
        now: T0,
    });
    answer(
        &mut m,
        &ask_for(&out, "/files"),
        files_of(
            "p1",
            &[
                ("plans/rollout.md", "synced"),
                ("plans/b.md", "synced"),
                ("plans/z.png", "synced"),
                ("plans/a.png", "synced"),
            ],
        ),
    );
    let view = |m: &AppModel| files_props(m).open.unwrap();
    let files = |m: &AppModel| {
        view(m)
            .tree
            .into_iter()
            .filter(|r| !r.is_folder)
            .map(|r| r.name)
            .collect::<Vec<_>>()
    };
    assert_eq!(view(&m).tab, ProjectTab::Plans);
    assert_eq!(view(&m).plans.files.len(), 2);
    assert_eq!(view(&m).plans.groups[0].rows[0].title, "Zulu");
    m.update(Msg::SetFileOrder(FileOrder::Name));
    assert_eq!(view(&m).plans.groups[0].rows[0].title, "Alpha");
    let out = m.update(Msg::OpenFileHistory {
        project: ProjectId::new("p1"),
        file: api::ProjectFileId::new("f-0"),
        now: T0,
    });
    answer(
        &mut m,
        &ask_for(&out, "/f-0/content"),
        content_of("# Rollout\n- [x] Prepare\n- [ ] Verify"),
    );
    let h = view(&m).history.unwrap();
    assert_eq!(h.steps.len(), 2);
    assert_eq!(h.steps[0].status, "done");
    assert_eq!(h.steps[1].text, "Verify");
    m.update(Msg::SetFileFullScreen(true));
    m.update(Msg::DismissOverlay);
    assert_eq!(view(&m).history.unwrap().file, "f-0");
    m.update(Msg::SetProjectTab(ProjectTab::Docs));
    assert_eq!(files(&m), ["a.png", "z.png"]);
    assert!(!view(&m).tree[0].deletable);
    m.update(Msg::SetFileOrder(FileOrder::Recent));
    assert_eq!(files(&m), ["z.png", "a.png"]);
    m.update(Msg::SetFileOrder(FileOrder::Oldest));
    assert_eq!(files(&m), ["a.png", "z.png"]);
    m.update(Msg::TogglePlanFiles);
    assert_eq!(files(&m), ["a.png", "z.png", "b.md", "rollout.md"]);
    assert_eq!(view(&m).plans.sort, Some(FileOrder::Name));
}

#[test]
fn web_plans_require_current_consent_and_matching_synced_bytes() {
    let me: api::requests::MeAnswer = serde_json::from_value(testkit::example("me")).unwrap();
    let mut p = project("p", "shop", &[], "ok");
    p["team"] = json!(me.teams[0].id);
    p["follow"] = json!("on");
    let mut m = with_projects(&[], &[p]);
    account_read(
        &mut m,
        api::local::AccountAnswer::SignedIn {
            server: "https://sync.example.com".into(),
            me,
        },
    );
    let project = ProjectId::new("p");
    let mut out = vec![];
    m.read_files(&mut out, project.clone(), T0);
    let path = "plans/build.md";
    let mut files = files_of("p", &[(path, "synced")]);
    files["files"][0]["seen"] = json!("digest");
    answer(&mut m, &ask_for(&out, "/local/projects/p/files"), files);
    m.web_poll(&mut out, &project, true);
    assert_eq!(asks_ending(&out, "/launch-poll"), 0);
    let toggle = |on, id: &str| Msg::WebPlans(project.clone(), on, api::LaunchId::new(id));
    let first = ask_for(&m.update(toggle(true, "old")), "/launch-poll");
    assert_eq!(
        first.body.as_ref().unwrap()["agents"],
        json!(["claude-code"])
    );
    let job = json!({"server_time":T0.0,"launch":{"id":"l","machine":"m","file":"f-0","path":path,
       "agent":"claude-code","version":1,"sha256":"digest","delivery":"claimed","expires_at":T0.0+30000}});
    m.update(toggle(false, "off"));
    let second = ask_for(&m.update(toggle(true, "new")), "/launch-poll");
    let opens = |out: Vec<Out>| out.iter().any(|o| matches!(o, Out::WebTerminal { .. }));
    assert!(!opens(answer(&mut m, &first, job.clone())));
    // The plan waits for something: an agent started from the web is told so too.
    let mut plan = testkit::example("local.plans")["plans"][0].clone();
    plan["project"]["id"] = json!("p");
    plan["path"] = json!(path);
    plan["order"]["lines"] = json!(["Waits for: @luis: order two scanners"]);
    let mut read = vec![];
    m.read_plans(&mut read, T0);
    let plans = json!({"server_time": T0.0, "plans": [plan]});
    answer(&mut m, &ask_for(&read, "/local/plans"), plans);
    let out = answer(&mut m, &second, job.clone());
    let command = out.iter().find_map(|o| match o {
        Out::WebTerminal { command, .. } => Some(command.as_str()),
        _ => None,
    });
    let command = command.expect("a terminal");
    assert!(command.contains("This plan is not free yet."), "{command}");
    assert!(!opens(answer(&mut m, &second, job.clone())));
    let mut changed = job;
    changed["launch"]["sha256"] = json!("changed");
    let mut polls = vec![];
    m.web_poll(&mut polls, &project, true);
    assert!(!opens(answer(
        &mut m,
        &ask_for(&polls, "/launch-poll"),
        changed
    )));
    m.update(Msg::Disconnected { now: T0 });
    assert!(m.web_plans.is_empty());
}

#[test]
fn projects_search_matches_repositories_and_workspace_changes_clear_both_searches() {
    let mut m = with_projects(
        &[],
        &[
            project("p1", "shop", &[REPO], "ok"),
            project("p2", "brand", &[], "ok"),
        ],
    );
    m.update(Msg::SetProjectsSearch("SHOP repo-0b8".into()));
    let rows = files_props(&m).projects;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].name, "shop");
    m.update(Msg::SetPlansSearch("test".into()));
    m.update(Msg::SelectLocalWorkspace);
    assert!(m.projects_search.is_empty() && m.plans_search.is_empty());
}
