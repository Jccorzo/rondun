use super::*;
use crate::load::Look;

mod cards;
mod files;
mod launch;
mod links;
mod media;
mod moves;
mod people;
mod plan_change;
mod plans;
mod resolve;
mod sessions;

const T0: Millis = Millis(1_797_163_200_000);

fn asks(out: &[Out]) -> Vec<Ask> {
    out.iter()
        .filter_map(|o| match o {
            Out::Ask(a) => Some(a.clone()),
            _ => None,
        })
        .collect()
}

fn ask_for(out: &[Out], path_end: &str) -> Ask {
    asks(out)
        .into_iter()
        .find(|a| a.path.ends_with(path_end))
        .unwrap_or_else(|| panic!("no request for {path_end} in {out:?}"))
}

fn answer(m: &mut AppModel, a: &Ask, body: serde_json::Value) -> Vec<Out> {
    m.update(Msg::Answer {
        id: a.id,
        status: 200,
        body,
        now: T0,
    })
}

fn board_with(words: &[(&str, &str)]) -> serde_json::Value {
    let mut b = testkit::example("board");
    let repo = testkit::example("local.repositories")["repositories"][0]["repository"].clone();
    b["repository"] = repo;
    b["sessions"] = words
        .iter()
        .map(|(word, id)| {
            let mut s = testkit::example(&format!("session.{word}"));
            s.as_object_mut().unwrap().remove("server_time");
            s["id"] = (*id).into();
            s
        })
        .collect();
    b
}

/// A model connected to the core, with one repository whose board holds `words`.
fn connected(words: &[(&str, &str)]) -> AppModel {
    connected_with_ledger(
        words,
        serde_json::json!({"server_time": T0.0, "weeks": [], "loops": []}),
    )
}

/// [`connected`], with the core's weekly counts and loop watches.
fn connected_with_ledger(words: &[(&str, &str)], ledger: serde_json::Value) -> AppModel {
    let mut m = AppModel::new(Offset(0));
    let out = m.update(Msg::Connected {
        core_version: "0.1.0".into(),
        compatible: true,
        now: T0,
    });
    answer(
        &mut m,
        &ask_for(&out, "/local/tools"),
        testkit::example("tool.connected"),
    );
    answer(
        &mut m,
        &ask_for(&out, "/local/projects"),
        serde_json::json!({"server_time": T0.0, "projects": []}),
    );
    answer(
        &mut m,
        &ask_for(&out, "/local/sessions/summary"),
        serde_json::json!({"server_time": T0.0, "sessions": []}),
    );
    answer(
        &mut m,
        &ask_for(&out, "/local/plans"),
        serde_json::json!({"server_time": T0.0, "plans": []}),
    );
    answer(
        &mut m,
        &ask_for(&out, "/local/settings"),
        serde_json::json!({
            "version": 1,
            "continue_with": "ask",
            "team_features": "off",
            "share_counts": "off",
            "pilot_phase": "none"
        }),
    );
    answer(
        &mut m,
        &ask_for(&out, "/local/stops"),
        serde_json::json!({"server_time": T0.0, "stops": []}),
    );
    answer(&mut m, &ask_for(&out, "/local/ledger"), ledger);
    answer(
        &mut m,
        &ask_for(&out, "/local/files/settings"),
        testkit::example("local.files_settings"),
    );
    answer(
        &mut m,
        &ask_for(&out, "/local/transfers"),
        serde_json::json!({"server_time": T0.0, "transfers": []}),
    );
    let out = answer(
        &mut m,
        &ask_for(&out, "/local/repositories"),
        testkit::example("local.repositories"),
    );
    answer(&mut m, &ask_for(&out, "/board"), board_with(words));
    m
}

#[test]
fn connecting_reads_tools_repositories_then_each_board() {
    let m = connected(&[("working", "a"), ("stopped", "b")]);
    assert_eq!(m.rows().len(), 2);
    // The first session of the list is selected and its plan and files are read.
    assert_eq!(m.pending(), 2);
    // The screen's Needs you: the stopped session (the core's count says 2).
    assert_eq!(m.needs_you(), 1);
    assert!(!m.is_first_open());
}

#[test]
fn an_old_board_answer_never_replaces_a_newer_one() {
    let mut m = connected(&[("working", "a")]);
    let repo = m.boards.keys().next().unwrap().clone();
    let first = m.update(Msg::Event {
        repository: repo.clone(),
        kind: FeedKind::Session.into(),
        entity: "a".into(),
        now: T0,
    });
    let second = m.update(Msg::Event {
        repository: repo,
        kind: FeedKind::Session.into(),
        entity: "a".into(),
        now: T0,
    });
    answer(
        &mut m,
        &ask_for(&second, "/board"),
        board_with(&[("stopped", "a")]),
    );
    answer(
        &mut m,
        &ask_for(&first, "/board"),
        board_with(&[("working", "a")]),
    );
    assert_eq!(
        m.rows()[0].session_view.word.known(),
        Some(SessionWord::Stopped)
    );
}

#[test]
fn a_limit_stop_notification_has_a_continue_action() {
    let mut m = AppModel::new(Offset(0));
    let out = m.update(Msg::Connected {
        core_version: "0.1.12".into(),
        compatible: true,
        now: T0,
    });
    let repo_id = testkit::example("local.repositories")["repositories"][0]["repository"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    answer(
        &mut m,
        &ask_for(&out, "/local/tools"),
        four_tools("connected"),
    );
    answer(
        &mut m,
        &ask_for(&out, "/local/repositories"),
        testkit::example("local.repositories"),
    );
    // Stops arrive BEFORE settings settle: notification waits for settings so the action label
    // reflects the saved `continue_with` choice.
    let stop_payload = serde_json::json!({
        "server_time": T0.0,
        "stops": [{
            "id": "stop-1",
            "session": "sess-a",
            "repository": repo_id,
            "agent": "claude-code",
            "kind": "limit",
            "state": "open",
            "stopped_at": T0.0,
            "notified_at": null,
            "ended_at": null,
            "takeover": null
        }]
    });
    let before_settings = answer(&mut m, &ask_for(&out, "/local/stops"), stop_payload.clone());
    assert!(
        !before_settings
            .iter()
            .any(|o| matches!(o, Out::Notify { .. })),
        "waits for machine_settings to settle before choosing notification action"
    );
    let after_settings = answer(
        &mut m,
        &ask_for(&out, "/local/settings"),
        serde_json::json!({
            "version": 2,
            "continue_with": "codex",
            "team_features": "off",
            "share_counts": "off",
            "pilot_phase": "none"
        }),
    );
    assert!(
        after_settings.iter().any(|o| matches!(
            o,
            Out::Notify { title, body, tag, action }
                if tag == "session:sess-a"
                    && title.contains("Claude Code")
                    && body.contains("usage limit")
                    && body.contains("shop")
                    && action.as_ref() == Some(&("continue:codex".into(), "Continue in Codex".into()))
        )),
        "expected limit stop notification with Continue in Codex action, got {after_settings:?}"
    );
    let notified_ask = ask_for(&after_settings, "/local/stops/stop-1/notified");
    assert_eq!(notified_ask.method, Method::Post);
    answer(
        &mut m,
        &notified_ask,
        serde_json::json!({
            "server_time": T0.0,
            "id": "stop-1",
            "session": "sess-a",
            "repository": repo_id,
            "agent": "claude-code",
            "kind": "limit",
            "state": "open",
            "stopped_at": T0.0,
            "notified_at": T0.0,
            "ended_at": null,
            "takeover": null
        }),
    );
}

#[test]
fn a_restart_does_not_notify_a_stop_already_notified() {
    let mut m = AppModel::new(Offset(0));
    let out = m.update(Msg::Connected {
        core_version: "0.1.12".into(),
        compatible: true,
        now: T0,
    });
    let repo_id = testkit::example("local.repositories")["repositories"][0]["repository"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    answer(
        &mut m,
        &ask_for(&out, "/local/settings"),
        serde_json::json!({
            "version": 1,
            "continue_with": "ask",
            "team_features": "off",
            "share_counts": "off",
            "pilot_phase": "none"
        }),
    );
    let out = answer(
        &mut m,
        &ask_for(&out, "/local/stops"),
        serde_json::json!({
            "server_time": T0.0,
            "stops": [{
                "id": "stop-1",
                "session": "sess-a",
                "repository": repo_id,
                "agent": "claude-code",
                "kind": "limit",
                "state": "open",
                "stopped_at": T0.0,
                "notified_at": T0.0,
                "ended_at": null,
                "takeover": null
            }]
        }),
    );
    assert!(
        !out.iter().any(|o| matches!(o, Out::Notify { .. })),
        "a stop already marked notified_at in the core must never notify again after restart"
    );
}

#[test]
fn the_button_stays_busy_until_the_terminal_opened_and_the_launch_runs() {
    let mut m = connected(&[("stopped", "sess-no-item")]);
    // Strip the item from the stopped session to reproduce the real-world bug where a stopped
    // session had no item row yet (`item: null`).
    let repo = m.boards.keys().next().unwrap().clone();
    if let Some(board) = m.boards.get_mut(&repo).and_then(Load::data_mut) {
        board.sessions[0].item = None;
    }
    let row = m
        .rows()
        .into_iter()
        .find(|r| r.session.as_str() == "sess-no-item")
        .unwrap();
    assert!(
        row.can_continue(),
        "stopped session without item can still continue"
    );

    m.update(Msg::OpenWorkHandover {
        session: SessionId::new("sess-no-item"),
    });
    m.update(Msg::PickTool(Agent::Antigravity));
    let out = m.update(Msg::StartLocalContinue { now: T0 });
    let start_ask = ask_for(&out, "/local/continue/start");
    assert_eq!(start_ask.method, Method::Post);
    assert_eq!(
        start_ask
            .body
            .as_ref()
            .and_then(|b| b.get("session"))
            .and_then(|v| v.as_str()),
        Some("sess-no-item")
    );
    let Screen::Work(w) = &m.screen else {
        panic!("Work")
    };
    assert!(
        w.cont.busy(),
        "busy while local_continue_start is in flight"
    );
    assert_eq!(
        m.work_props(w, T0).cont.phase,
        crate::props::ContinuePhase::Launching
    );

    let out = answer(
        &mut m,
        &start_ask,
        serde_json::json!({
            "launch": "launch-1",
            "script": "/Users/ana/code/shop.continue-1/.rondun/handoff/start.sh",
            "folder": "/Users/ana/code/shop.continue-1"
        }),
    );
    assert!(
        out.iter().any(|o| matches!(
            o,
            Out::OpenTerminal { folder, command }
                if folder == "/Users/ana/code/shop.continue-1"
                    && command == "sh /Users/ana/code/shop.continue-1/.rondun/handoff/start.sh"
        )),
        "expected Out::OpenTerminal on start.sh, got {out:?}"
    );
    // Still busy until Terminal actually opens!
    let Screen::Work(w) = &m.screen else {
        panic!("Work")
    };
    assert!(w.cont.busy(), "stays busy until TerminalOpened arrives");
    assert_eq!(
        m.work_props(w, T0).cont.phase,
        crate::props::ContinuePhase::Launching
    );

    // Terminal opens: now Waiting for the new provider to start.
    m.update(Msg::TerminalOpened);
    let Screen::Work(w) = &m.screen else {
        panic!("Work")
    };
    assert!(!w.cont.busy());
    let wp = m.work_props(w, T0);
    assert_eq!(wp.cont.phase, crate::props::ContinuePhase::Waiting);
    assert!(wp.cont.message.contains("Waiting for Antigravity to start"));
    assert_eq!(
        wp.cont.worktree_folder.as_deref(),
        Some("/Users/ana/code/shop.continue-1")
    );

    // Core reports the old session as TakenOver on the next board read -> Continued!
    let event_out = m.update(Msg::Event {
        repository: repo,
        kind: FeedKind::Session.into(),
        entity: "sess-no-item".into(),
        now: T0,
    });
    answer(
        &mut m,
        &ask_for(&event_out, "/board"),
        board_with(&[("taken_over", "sess-no-item")]),
    );
    let Screen::Work(w) = &m.screen else {
        panic!("Work")
    };
    assert_eq!(
        m.work_props(w, T0).cont.phase,
        crate::props::ContinuePhase::Continued
    );
    assert!(
        m.work_props(w, T0)
            .cont
            .message
            .contains("Continued in Antigravity")
    );
}

#[test]
fn a_fence_refusal_shows_reason_and_manual_fallback_and_allows_switching_tool() {
    let mut m = connected(&[("stopped", "sess-fence")]);
    m.update(Msg::OpenWorkHandover {
        session: SessionId::new("sess-fence"),
    });
    m.update(Msg::PickTool(Agent::Codex));
    let out = m.update(Msg::StartLocalContinue { now: T0 });
    let start_ask = ask_for(&out, "/local/continue/start");
    m.update(Msg::Answer {
        id: start_ask.id,
        status: 409,
        body: serde_json::json!({
            "error": {
                "code": "not_allowed",
                "message": "Codex is not installed on this computer."
            },
            "current": {
                "about": "fence",
                "support": "refused",
                "refusal": "tool_missing",
                "checked_at": T0.0
            }
        }),
        now: T0,
    });
    let Screen::Work(w) = &m.screen else {
        panic!("Work")
    };
    let wp = m.work_props(w, T0);
    assert_eq!(wp.cont.phase, crate::props::ContinuePhase::Failed);
    assert!(wp.cont.fence_refused);
    assert!(wp.cont.message.contains("Codex is not installed"));
    assert!(wp.cont.fallback_command.contains("--print"));

    // Picking another provider immediately returns to Picking so the user can retry.
    m.update(Msg::PickTool(Agent::Antigravity));
    let Screen::Work(w) = &m.screen else {
        panic!("Work")
    };
    assert_eq!(
        w.cont,
        Continue::Picking {
            tool: Some(Agent::Antigravity)
        }
    );
}

#[test]
fn continue_with_setting_saves_and_handles_stale_409() {
    let mut m = connected(&[]);
    let out = m.update(Msg::SetContinueWith {
        choice: ContinueWith::Codex,
        now: T0,
    });
    let put = ask_for(&out, "/local/settings");
    assert_eq!(put.method, Method::Put);
    assert_eq!(
        put.body
            .as_ref()
            .and_then(|b| b.get("seen_version"))
            .and_then(|v| v.as_i64()),
        Some(1)
    );
    assert!(m.settings_save_busy);

    // 409 stale carries Current::MachineSettings -> updates the shown setting & reports why.
    m.update(Msg::Answer {
        id: put.id,
        status: 409,
        body: serde_json::json!({
            "error": {
                "code": "stale",
                "message": "Machine settings changed elsewhere."
            },
            "current": {
                "about": "machine_settings",
                "version": 4,
                "continue_with": "claude-code",
                "team_features": "off",
                "share_counts": "off",
                "pilot_phase": "none"
            }
        }),
        now: T0,
    });
    assert!(!m.settings_save_busy);
    assert_eq!(m.continue_with_setting(), ContinueWith::ClaudeCode);
    assert_eq!(m.settings_props(T0).continue_with, "claude-code");
    assert!(m.settings_props(T0).continue_with_error.is_some());
}

#[test]
fn losing_the_core_fails_what_waits_and_turns_writes_off() {
    let mut m = connected(&[]);
    let out = m.update(Msg::Connect {
        tool: Agent::ClaudeCode,
        now: T0,
    });
    answer(
        &mut m,
        &ask_for(&out, "/preview"),
        testkit::example("preview.connect"),
    );
    m.update(Msg::Apply { now: T0 });
    assert!(matches!(&m.screen, Screen::Review(r) if r.busy()));
    m.update(Msg::Disconnected { now: T0 });
    // Not busy forever, and never "done".
    assert!(matches!(&m.screen, Screen::Review(Review::Failed { .. })));
    assert_eq!(m.pending(), 0);
    assert!(!m.connection.may_write());
    // Data stays on screen, and turns stale when read later.
    assert_eq!(m.tools.data().map(|t| t.tools.len()), Some(1));
    assert!(matches!(
        m.tools.look(T0 + Millis(31_000)),
        Look::Stale { .. }
    ));
}

#[test]
fn an_applied_connection_leads_to_the_first_steps_and_reads_the_tools_again() {
    let mut m = connected(&[]);
    let out = m.update(Msg::Connect {
        tool: Agent::ClaudeCode,
        now: T0,
    });
    answer(
        &mut m,
        &ask_for(&out, "/preview"),
        testkit::example("preview.connect"),
    );
    let out = m.update(Msg::Apply { now: T0 });
    let apply = ask_for(&out, "/apply");
    let body: SetupApply = serde_json::from_value(apply.body.clone().unwrap()).unwrap();
    assert_eq!(
        body.seen_sha256,
        Some("5f0c".repeat(16)),
        "sends what the person saw"
    );
    let mut tool = testkit::example("tool.waiting_first_event")["tools"][0].clone();
    tool["server_time"] = T0.0.into();
    let out = answer(&mut m, &apply, tool);
    assert_eq!(
        m.screen,
        Screen::FirstSteps {
            tool: Agent::ClaudeCode
        }
    );
    let tools = ask_for(&out, "/local/tools");
    answer(&mut m, &tools, testkit::example("tool.waiting_first_event"));
    let steps = m.first_steps(Agent::ClaudeCode);
    assert!(steps.written && !steps.first_event && !steps.first_turn);
}

#[test]
fn a_refused_apply_shows_the_new_preview() {
    let mut m = connected(&[]);
    let out = m.update(Msg::Connect {
        tool: Agent::ClaudeCode,
        now: T0,
    });
    answer(
        &mut m,
        &ask_for(&out, "/preview"),
        testkit::example("preview.connect"),
    );
    let out = m.update(Msg::Apply { now: T0 });
    m.update(Msg::Answer {
        id: ask_for(&out, "/apply").id,
        status: 409,
        body: testkit::example("error.stale_preview"),
        now: T0,
    });
    assert!(matches!(&m.screen, Screen::Review(Review::Dropped { .. })));
}

#[test]
fn continue_offers_a_takeover_and_waits_for_the_real_start() {
    let mut m = connected(&[("stopped", "5e55a1c0-0000-4000-8000-000000000001")]);
    m.update(Msg::OpenWork {
        session: SessionId::new("5e55a1c0-0000-4000-8000-000000000001"),
    });
    m.update(Msg::OpenContinue);
    m.update(Msg::PickTool(Agent::Antigravity));
    let t = testkit::example("takeover.offered");
    let id = TakeoverId::new(t["id"].as_str().unwrap());
    let out = m.update(Msg::Continue {
        takeover: id.clone(),
        now: T0,
    });
    let offer = ask_for(&out, id.as_str());
    assert_eq!(offer.method, Method::Put);
    let body: TakeoverOffer = serde_json::from_value(offer.body.clone().unwrap()).unwrap();
    assert_eq!(
        body.reason.0,
        TakeoverReason::Limit,
        "stopped by a usage limit"
    );
    answer(&mut m, &offer, t);
    let out = m.update(Msg::OpenTerminal);
    assert!(out.iter().any(|o| matches!(o,
        Out::OpenTerminal { folder, command }
            if folder == "/Users/ana/code/shop" && command.ends_with("--with antigravity"))));
    // The feed says the takeover changed: it is read, and only its answer moves the panel.
    let repo = m.boards.keys().next().unwrap().clone();
    let out = m.update(Msg::Event {
        repository: repo,
        kind: FeedKind::Takeover.into(),
        entity: id.0.clone(),
        now: T0,
    });
    let read = ask_for(&out, id.as_str());
    assert_eq!(read.method, Method::Get);
    assert!(matches!(&m.screen, Screen::Work(w) if matches!(w.cont, Continue::Waiting { .. })));
    answer(&mut m, &read, testkit::example("takeover.accepted"));
    assert!(matches!(&m.screen, Screen::Work(w) if matches!(w.cont, Continue::Continued { .. })));
}

#[test]
fn an_answer_for_a_request_nobody_waits_for_is_dropped() {
    let mut m = connected(&[]);
    let before = m.clone();
    m.update(Msg::Answer {
        id: 999,
        status: 200,
        body: testkit::example("tool.connected"),
        now: T0,
    });
    assert_eq!(m, before);
}

#[test]
fn first_open_is_read_from_the_core() {
    let mut m = AppModel::new(Offset(0));
    let out = m.update(Msg::Connected {
        core_version: "0.1.0".into(),
        compatible: true,
        now: T0,
    });
    answer(
        &mut m,
        &ask_for(&out, "/local/tools"),
        testkit::example("tool.not_connected"),
    );
    m.welcome_if_first_open();
    assert_eq!(m.screen, Screen::Welcome);
    m.update(Msg::Show {
        section: Section::Tools,
        now: T0,
    });
    let out = m.update(Msg::LookForTools { now: T0 });
    assert_eq!(m.screen, Screen::Section(Section::Tools));
    assert_eq!(asks(&out).len(), 1);
}

#[test]
fn a_too_old_app_asks_for_nothing() {
    let mut m = AppModel::new(Offset(0));
    let out = m.update(Msg::Connected {
        core_version: "9.0.0".into(),
        compatible: false,
        now: T0,
    });
    assert!(out.is_empty());
    assert!(
        m.connection
            .banner(Offset(0))
            .unwrap()
            .contains("Update the app")
    );
}

/// The core says that a request takes long: the window says so until its answer comes, or until
/// the core is gone, which has a line of its own.
#[test]
fn what_takes_long_is_said_until_it_is_answered() {
    let mut m = AppModel::new(Offset(0));
    let connected = Msg::Connected {
        core_version: "0.1.0".into(),
        compatible: true,
        now: T0,
    };
    let out = m.update(connected);
    let tools = ask_for(&out, "/local/tools");
    let repositories = ask_for(&out, "/local/repositories");
    assert_eq!(m.shell_props().banner, None);
    // Not one of ours, or answered already.
    m.update(Msg::Working { id: 999, now: T0 });
    assert_eq!(m.shell_props().banner, None);

    let working = |id| Msg::Working { id, now: T0 };
    assert!(m.update(working(tools.id)).is_empty());
    let said = m.shell_props().banner.expect("a line");
    assert!(said.contains("still working"), "{said}");
    let out = answer(&mut m, &tools, testkit::example("tool.connected"));
    assert_eq!(m.shell_props().banner, None, "{out:?}");

    m.update(working(repositories.id));
    m.update(Msg::Disconnected { now: T0 });
    let said = m.shell_props().banner.expect("a line");
    assert!(said.contains("Can't reach"), "{said}");
}

/// A repository the core first sees after the app connected (a hook started a session in a new
/// folder) shows up at the next poll: the list of repositories is read again with the boards.
#[test]
fn a_repository_that_appears_after_connecting_is_read_at_the_next_poll() {
    let mut m = AppModel::new(Offset(0));
    let out = m.update(Msg::Connected {
        core_version: "0.1.0".into(),
        compatible: true,
        now: T0,
    });
    answer(
        &mut m,
        &ask_for(&out, "/local/tools"),
        testkit::example("tool.connected"),
    );
    let mut none = testkit::example("local.repositories");
    none["repositories"] = serde_json::json!([]);
    answer(&mut m, &ask_for(&out, "/local/repositories"), none);
    assert!(m.rows().is_empty());
    let later = T0 + Millis(POLL_EVERY_MS);
    let out = m.update(Msg::Tick { now: later });
    let out = answer(
        &mut m,
        &ask_for(&out, "/local/repositories"),
        testkit::example("local.repositories"),
    );
    answer(
        &mut m,
        &ask_for(&out, "/board"),
        board_with(&[("working", "a")]),
    );
    assert_eq!(m.rows().len(), 1);
}

/// Tools reads the sign-in; Sign in runs the command, opens the approval page once when the
/// code comes, and the footer says who is signed in only once that is read.
#[test]
fn account_sign_in_runs_the_command_and_the_footer_follows_what_is_read() {
    let mut m = AppModel::new(Offset(0));
    let out = m.update(Msg::Show {
        section: Section::Tools,
        now: T0,
    });
    let read = out
        .iter()
        .find_map(|o| match o {
            Out::ReadAccount { generation } => Some(*generation),
            _ => None,
        })
        .expect("Tools reads the sign-in");
    m.update(Msg::AccountRead {
        generation: read,
        read: Ok(api::local::AccountAnswer::SignedOut),
        failed: None,
    });
    assert!(
        m.shell_props()
            .footer
            .ends_with("Not signed in. Saved work stays on this computer.")
    );
    let crate::props::ScreenProps::Tools(tools) = m.screen_props(T0) else {
        panic!("Tools");
    };
    assert!(tools.account.sign_in);

    let out = m.update(Msg::AskSignIn);
    let [Out::SignIn { attempt }] = out.as_slice() else {
        panic!("{out:?}");
    };
    let attempt = *attempt;
    let code = |m: &mut AppModel| {
        m.update(Msg::SignInCode {
            attempt,
            code: "WDJB-MJHT".into(),
            url: "https://app.rondun.com/device?code=WDJB-MJHT".into(),
        })
    };
    assert_eq!(
        code(&mut m),
        vec![Out::OpenUrl(
            "https://app.rondun.com/device?code=WDJB-MJHT".into()
        )]
    );
    assert!(code(&mut m).is_empty(), "the page opens once");
    let mut me: api::requests::MeAnswer = serde_json::from_value(testkit::example("me")).unwrap();
    me.person.name = "Ana".into();
    m.update(Msg::AccountRead {
        generation: attempt,
        read: Ok(api::local::AccountAnswer::SignedIn {
            server: "https://sync.example.com".into(),
            me,
        }),
        failed: None,
    });
    assert!(m.shell_props().footer.contains("Signed in as Ana."));
    let out = m.update(Msg::AskSignOut);
    assert!(matches!(out.as_slice(), [Out::SignOut { .. }]), "{out:?}");
}

/// The core's tools answer: each of the four found, with `word` for every one.
fn four_tools(word: &str) -> serde_json::Value {
    serde_json::json!({
        "server_time": T0.0,
        "tools": [
            {"tool": "claude-code", "connection": word, "found": true, "file": "/Users/ana/.claude/settings.json"},
            {"tool": "antigravity", "connection": word, "found": true, "file": "/Users/ana/.gemini/config/hooks.json"},
            {"tool": "codex", "connection": word, "found": true, "file": "/Users/ana/.codex/hooks.json"},
            {"tool": "cursor", "connection": word, "found": true, "file": "/Users/ana/.grok/hooks/rondun.json"},
        ],
    })
}

/// Codex and Grok Build connect and disconnect like the other two, and each opens the review
/// of its own file.
#[test]
fn all_four_tools_connect_and_disconnect() {
    for (word, can_connect, can_disconnect) in [
        ("not_connected", true, false),
        ("waiting_first_event", false, true),
    ] {
        let mut m = AppModel::new(Offset(0));
        let out = m.update(Msg::Connected {
            core_version: "0.1.0".into(),
            compatible: true,
            now: T0,
        });
        answer(&mut m, &ask_for(&out, "/local/tools"), four_tools(word));
        let props = m.tools_props(T0);
        assert_eq!(props.rows.len(), 4);
        for row in &props.rows {
            assert_eq!(row.can_connect, can_connect, "{word}: {}", row.name);
            assert_eq!(row.can_disconnect, can_disconnect, "{word}: {}", row.name);
            assert!(!row.reports.is_empty(), "{}", row.name);
        }
        for tool in [Agent::Codex, Agent::Cursor] {
            let msg = if can_connect {
                Msg::Connect { tool, now: T0 }
            } else {
                Msg::Disconnect { tool, now: T0 }
            };
            let out = m.update(msg);
            let preview = ask_for(&out, "/preview");
            assert!(
                preview.path.contains(&format!("/{}/", tool.as_str())),
                "{}",
                preview.path
            );
            m.update(Msg::Back);
        }
    }
}

/// Work can go to Codex or Grok Build once they are connected.
#[test]
fn continue_offers_codex_and_grok_build() {
    let session = "5e55a1c0-0000-4000-8000-000000000001";
    let mut m = AppModel::new(Offset(0));
    let out = m.update(Msg::Connected {
        core_version: "0.1.0".into(),
        compatible: true,
        now: T0,
    });
    let mut settings = settings_with_phase("none");
    settings["continue_with"] = "cursor".into();
    answer(&mut m, &ask_for(&out, "/local/settings"), settings);
    answer(
        &mut m,
        &ask_for(&out, "/local/tools"),
        four_tools("connected"),
    );
    answer(
        &mut m,
        &ask_for(&out, "/local/projects"),
        serde_json::json!({"server_time": T0.0, "projects": []}),
    );
    answer(
        &mut m,
        &ask_for(&out, "/local/sessions/summary"),
        serde_json::json!({"server_time": T0.0, "sessions": []}),
    );
    let out = answer(
        &mut m,
        &ask_for(&out, "/local/repositories"),
        testkit::example("local.repositories"),
    );
    answer(
        &mut m,
        &ask_for(&out, "/board"),
        board_with(&[("stopped", session)]),
    );
    let session = SessionId::new(session);
    m.update(Msg::OpenWork {
        session: session.clone(),
    });
    m.update(Msg::OpenContinue);
    let Screen::Work(w) = &m.screen else {
        panic!("{:?}", m.screen)
    };
    let props = m.work_props(w, T0);
    assert_eq!(props.cont.picked_word, "cursor");
    assert!(props.row.as_ref().unwrap().direct_continue);
    for word in ["codex", "cursor"] {
        let t = props.cont.tools.iter().find(|t| t.word == word).unwrap();
        assert!(t.enabled, "{word}: {}", t.reason);
    }
}

/// Codex's first steps say how to trust its hooks: it runs none until then.
#[test]
fn codex_first_steps_ask_to_trust_the_hooks() {
    let m = AppModel::new(Offset(0));
    let p = m.first_steps_props(Agent::Codex);
    assert!(p.checks[0].contains("/hooks"), "{:?}", p.checks);
    let p = m.first_steps_props(Agent::Cursor);
    assert!(p.checks[0].contains("Grok Build"), "{:?}", p.checks);
}

#[test]
fn cancel_continue_closes_picking_and_back_remembers_history() {
    let mut m = connected(&[("stopped", "s1"), ("ended", "e1")]);
    m.update(Msg::Show {
        section: Section::History,
        now: T0,
    });
    m.update(Msg::OpenWork {
        session: SessionId::new("e1"),
    });
    m.update(Msg::OpenContinue);
    assert!(matches!(
        &m.screen,
        Screen::Work(w) if matches!(w.cont, Continue::Picking { .. })
    ));
    m.update(Msg::CancelContinue { now: T0 });
    assert!(matches!(
        &m.screen,
        Screen::Work(w) if w.cont == Continue::Closed && w.tab == WorkTab::Plan
    ));
    m.update(Msg::Back);
    assert_eq!(m.screen, Screen::Section(Section::History));
}

#[test]
fn look_again_in_the_first_steps_reads_the_tools_and_stays_there() {
    let mut m = AppModel::new(Offset(0));
    m.update(Msg::Connected {
        core_version: "0.1.0".into(),
        compatible: true,
        now: T0,
    });
    m.screen = Screen::Welcome;
    let out = m.update(Msg::LookForTools { now: T0 });
    assert_eq!(m.screen, Screen::Welcome);
    ask_for(&out, "/local/tools");
    // From any other screen it shows Providers.
    m.screen = Screen::Section(Section::Now);
    m.update(Msg::LookForTools { now: T0 });
    assert_eq!(m.screen, Screen::Section(Section::Tools));
}

#[test]
fn back_from_a_session_goes_to_the_list_it_was_opened_from() {
    for (section, label) in [
        (Section::Plans, "← Plans"),
        (Section::Files, "← Projects"),
        (Section::Now, "← Sessions"),
    ] {
        let mut m = connected(&[("stopped", "s1")]);
        m.update(Msg::Show { section, now: T0 });
        m.update(Msg::OpenWork {
            session: SessionId::new("s1"),
        });
        let crate::props::ScreenProps::Work(p) = m.screen_props(T0) else {
            panic!("the session's screen");
        };
        assert_eq!(p.back_label, label);
        // The sidebar keeps the list's section lit while its session is open.
        assert_eq!(m.shell_props().section, section);
        m.update(Msg::Back);
        assert_eq!(m.screen, Screen::Section(section));
    }
}

#[test]
fn onboarding_skips_linking_and_only_project_creation_writes_the_folder() {
    let mut m = AppModel::new(Offset(0));
    let out = m.update(Msg::Connected {
        core_version: "0.1.0".into(),
        compatible: true,
        now: T0,
    });
    answer(
        &mut m,
        &ask_for(&out, "/local/tools"),
        serde_json::json!({
            "server_time": T0.0,
            "tools": [
                {"tool": "claude-code", "connection": "not_connected", "found": true, "file": "~/.claude/settings.json"}
            ]
        }),
    );
    m.welcome_if_first_open();
    assert_eq!(m.screen, Screen::Welcome);
    assert_eq!(m.onboarding_step, OnboardingStep::SignIn);

    m.update(Msg::ChooseLocalOnly);
    assert_eq!(m.onboarding_step, OnboardingStep::Providers);

    let out = m.update(Msg::SetOnboardingStep {
        step: OnboardingStep::TryIt,
        now: T0,
    });
    assert!(asks(&out).is_empty());
    assert!(
        m.update(Msg::TrackFolderForNewProject { now: T0 })
            .is_empty()
    );
    assert!(m.update(Msg::PickFolder).is_empty());
    assert!(m.update(Msg::SubmitAddRepo { now: T0 }).is_empty());
    assert!(m.shell_props().add_repo.is_none());
    m.update(Msg::FinishOnboarding { now: T0 });
    m.update(Msg::OpenNewProject);
    m.update(Msg::SetNewProjectName("Storefront".into()));
    let out = m.update(Msg::TrackFolderForNewProject { now: T0 });
    ask_for(&out, "/local/repositories/scan");
    assert_eq!(m.update(Msg::PickFolder), vec![Out::PickFolder]);
    m.update(Msg::FolderPicked(Some("/Users/ana/Code/shop-api".into())));
    assert!(m.update(Msg::SubmitAddRepo { now: T0 }).is_empty());
    let draft = m.shell_props().new_project.unwrap();
    assert!(draft.can_submit);
    assert_eq!(draft.name, "Storefront");
    assert_eq!(draft.selected_count, 1);
    let out = m.update(Msg::SubmitNewProject {
        project_id: ProjectId::new("fresh"),
        now: T0,
    });
    let request = ask_for(&out, "/local/repositories/add");
    assert_eq!(
        request.body.unwrap(),
        serde_json::json!({
            "folder":"/Users/ana/Code/shop-api", "project":"fresh", "project_name":"Storefront"
        })
    );
}

#[test]
fn start_new_plan_creates_file_and_launches_provider() {
    let mut m = AppModel::new(Offset(0));
    let out = m.update(Msg::Connected {
        core_version: "0.1.7".into(),
        compatible: true,
        now: T0,
    });
    answer(
        &mut m,
        &ask_for(&out, "/local/tools"),
        serde_json::json!({
            "server_time": T0.0,
            "tools": [
                {"tool": "claude-code", "connection": "connected", "found": true, "file": "~/.claude/settings.json"},
                {"tool": "antigravity", "connection": "connected", "found": true, "file": "~/.gemini/config/hooks.json"}
            ]
        }),
    );
    answer(
        &mut m,
        &ask_for(&out, "/local/repositories"),
        serde_json::json!({
            "server_time": T0.0,
            "repositories": [{
                "folder": "/Users/ana/Code/shop",
                "is_git": true,
                "repository": {"id": "r1", "name": "shop", "home": "machine"}
            }]
        }),
    );
    answer(
        &mut m,
        &ask_for(&out, "/local/projects"),
        serde_json::json!({
            "server_time": T0.0,
            "projects": [{
                "project": {"id": "p1", "name": "shop"},
                "home": "machine",
                "follow": "on",
                "folder": "/Users/ana/.rondun/projects/shop",
                "folder_state": "ok",
                "counts": {"files": 0, "pending": 0, "incoming": 0, "held_back": 0, "refused": 0, "conflicts": 0},
                "repositories": [{"id": "r1", "name": "shop", "home": "machine"}],
                "shortcuts": [],
                "actions": []
            }]
        }),
    );

    m.update(Msg::OpenNewPlan {
        project: None,
        title: None,
        now: T0,
    });
    let modal = m.shell_props().new_plan.expect("new plan modal open");
    assert_eq!(modal.selected_project.as_deref(), Some("p1"));
    assert_eq!(modal.launch_folder.as_deref(), Some("/Users/ana/Code/shop"));

    m.update(Msg::SetNewPlanTitle("Add webhook retries".into()));
    m.update(Msg::SetNewPlanSteps(
        "Verify signature; Add retry queue".into(),
    ));
    let out = m.update(Msg::CreateNewPlan {
        launch: true,
        now: T0,
    });
    let create_ask = ask_for(&out, "/local/projects/p1/files/create");
    let created_path = create_ask
        .body
        .as_ref()
        .and_then(|b| b.get("path"))
        .and_then(serde_json::Value::as_str)
        .unwrap();
    assert!(created_path.starts_with("personal/plans/"));
    assert!(created_path.ends_with("-add-webhook-retries.md"));

    let out = answer(
        &mut m,
        &create_ask,
        serde_json::json!({
            "server_time": T0.0,
            "id": "f_plan",
            "path": created_path,
            "visibility": "personal",
            "word": "only_here",
            "held": null,
            "refused": null,
            "size": 120,
            "changed_at": T0.0,
            "conflict_of": null,
            "seen": "abc123",
            "plan_of": null
        }),
    );
    assert!(!m.new_plan.open);
    assert_eq!(m.screen, Screen::Section(Section::Files));
    assert_eq!(m.files.open.as_ref().map(|p| p.as_str()), Some("p1"));
    assert!(out.iter().any(|o| matches!(
        o,
        Out::OpenTerminal { folder, command }
        if folder == "/Users/ana/Code/shop" && command.starts_with("claude 'Read and implement the plan at /Users/ana/Code/shop/.rondun/files/shop/")
    )));

    // Antigravity launches by copying the prompt, opening the folder, and notifying.
    let out = m.update(Msg::StartPlanWithProvider {
        project: ProjectId::new("p1"),
        file_path: created_path.to_owned(),
        provider: Agent::Antigravity,
    });
    assert!(
        out.iter()
            .any(|o| matches!(o, Out::Copy(t) if t.contains(created_path)))
    );
    assert!(
        out.iter()
            .any(|o| matches!(o, Out::OpenPath(p) if p == "/Users/ana/Code/shop"))
    );
    assert!(
        out.iter()
            .any(|o| matches!(o, Out::Notify { title, .. } if title.contains("Antigravity")))
    );
}

#[test]
fn move_file_delete_project_and_quick_link_repo_flow() {
    let mut m = AppModel::new(Offset(0));
    let out = m.update(Msg::Connected {
        core_version: "0.1.7".into(),
        compatible: true,
        now: T0,
    });
    answer(
        &mut m,
        &ask_for(&out, "/local/repositories"),
        serde_json::json!({
            "server_time": T0.0,
            "repositories": [
                {"folder": "/Users/ana/Code/shop", "is_git": true, "repository": {"id": "r1", "name": "shop", "home": "machine"}},
                {"folder": "/Users/ana/Code/web", "is_git": true, "repository": {"id": "r2", "name": "web", "home": "machine"}}
            ]
        }),
    );
    answer(
        &mut m,
        &ask_for(&out, "/local/projects"),
        serde_json::json!({
            "server_time": T0.0,
            "projects": [
                {
                    "project": {"id": "p1", "name": "shop"},
                    "home": "machine",
                    "follow": "on",
                    "folder": "/Users/ana/.rondun/projects/shop",
                    "folder_state": "ok",
                    "counts": {"files": 1, "pending": 0, "incoming": 0, "held_back": 0, "refused": 0, "conflicts": 0},
                    "repositories": [{"id": "r1", "name": "shop", "home": "machine"}],
                    "shortcuts": [],
                    "actions": []
                },
                {
                    "project": {"id": "p2", "name": "backend"},
                    "home": "machine",
                    "follow": "on",
                    "folder": "/Users/ana/.rondun/projects/backend",
                    "folder_state": "ok",
                    "counts": {"files": 0, "pending": 0, "incoming": 0, "held_back": 0, "refused": 0, "conflicts": 0},
                    "repositories": [],
                    "shortcuts": [],
                    "actions": []
                }
            ]
        }),
    );

    m.update(Msg::OpenProject {
        project: ProjectId::new("p1"),
        now: T0,
    });
    let open = m.files_props(T0).open.expect("p1 open");
    assert_eq!(open.linkable_repos.len(), 1);
    assert_eq!(open.linkable_repos[0].name, "web");
    assert_eq!(open.other_projects, vec![("p2".into(), "backend".into())]);

    // The open project owns the destination.
    m.update(Msg::OpenAddRepoForProject {
        project: ProjectId::new("p2"),
        now: T0,
    });
    assert!(m.shell_props().add_repo.is_none());
    assert!(
        m.update(Msg::LinkExistingRepo {
            repo: RepositoryId::new("r2"),
            from_project: None,
            to_project: ProjectId::new("p2"),
            now: T0
        })
        .is_empty()
    );
    // 1-click link existing repo r2 into p1.
    let out = m.update(Msg::LinkExistingRepo {
        repo: RepositoryId::new("r2"),
        from_project: None,
        to_project: ProjectId::new("p1"),
        now: T0,
    });
    assert!(
        asks(&out)
            .iter()
            .any(|a| a.path.ends_with("/local/repositories/r2/project"))
    );

    // Move plan file from p1 to p2.
    let out = m.update(Msg::MoveProjectFile {
        from_project: ProjectId::new("p1"),
        file: api::ProjectFileId::new("f1"),
        to_project: ProjectId::new("p2"),
        now: T0,
    });
    let move_ask = ask_for(&out, "/local/projects/p1/files/f1/move");
    answer(
        &mut m,
        &move_ask,
        serde_json::json!({
            "server_time": T0.0,
            "id": "f2",
            "path": "personal/plans/2026-12-15-retries.md",
            "visibility": "personal",
            "word": "only_here",
            "held": null,
            "refused": null,
            "size": 40,
            "changed_at": T0.0,
            "conflict_of": null,
            "seen": "abc",
            "plan_of": null
        }),
    );
    assert_eq!(m.files.open.as_ref().map(|p| p.as_str()), Some("p2"));

    // OpenAddRepoForProject pre-locks the modal to p2.
    m.update(Msg::OpenAddRepoForProject {
        project: ProjectId::new("p2"),
        now: T0,
    });
    assert_eq!(
        m.shell_props()
            .add_repo
            .as_ref()
            .and_then(|a| a.locked_project_name.as_deref()),
        Some("backend")
    );
    m.update(Msg::SetAddRepoFolder("/Users/ana/api".into()));
    let out = m.update(Msg::SubmitAddRepo { now: T0 });
    let body = ask_for(&out, "/local/repositories/add").body.unwrap();
    assert_eq!(body["project"], "p2");
    assert!(body.get("project_name").is_none());
    m.update(Msg::CloseAddRepo);

    // Two-step remove project.
    m.update(Msg::AskDeleteProject(ProjectId::new("p2")));
    assert!(m.files_props(T0).open.unwrap().confirm_delete);
    let out = m.update(Msg::ConfirmDeleteProject {
        project: ProjectId::new("p2"),
        now: T0,
    });
    let del_ask = ask_for(&out, "/local/projects/p2/delete");
    answer(&mut m, &del_ask, serde_json::json!({"server_time": T0.0}));
    assert!(m.files.open.is_none());
    assert!(m.confirm_delete_project.is_none());
}

#[test]
fn team_shared_local_repo_routes_board_and_takeovers_under_its_team_id() {
    let mut m = AppModel::new(Offset(0));
    let out = m.update(Msg::Connected {
        core_version: "0.1.7".into(),
        compatible: true,
        now: T0,
    });
    answer(
        &mut m,
        &ask_for(&out, "/local/tools"),
        testkit::example("tool.connected"),
    );
    let mut repos = testkit::example("local.repositories");
    let local_id = repos["repositories"][0]["repository"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut team_repo = repos["repositories"][0].clone();
    team_repo["folder"] = "/Users/ana/code/cloud".into();
    team_repo["team"] = "team-acme".into();
    team_repo["repository"]["id"] = "repo-cloud".into();
    team_repo["repository"]["name"] = "cloud".into();
    team_repo["repository"]["home"] = "team".into();
    repos["repositories"]
        .as_array_mut()
        .unwrap()
        .push(team_repo);

    let out = answer(&mut m, &ask_for(&out, "/local/repositories"), repos);
    let board_asks: Vec<String> = asks(&out)
        .into_iter()
        .filter(|a| a.path.ends_with("/board"))
        .map(|a| a.path)
        .collect();
    assert!(
        board_asks
            .iter()
            .any(|p| p == &format!("/v0/teams/local/repositories/{local_id}/board")),
        "machine-home repo must use local team: {board_asks:?}"
    );
    assert!(
        board_asks
            .iter()
            .any(|p| p == "/v0/teams/team-acme/repositories/repo-cloud/board"),
        "team-home local repo must use its team id, not local: {board_asks:?}"
    );

    // Populate cloud's board with a stopped session and verify takeover routes use team-acme.
    let mut cloud_board = board_with(&[("stopped", "5e55a1c0-0000-4000-8000-000000000099")]);
    cloud_board["repository"]["id"] = "repo-cloud".into();
    cloud_board["repository"]["name"] = "cloud".into();
    cloud_board["repository"]["home"] = "team".into();
    answer(
        &mut m,
        &ask_for(&out, "/teams/team-acme/repositories/repo-cloud/board"),
        cloud_board,
    );
    assert!(m.now_props(T0).look.failed.is_none());

    m.update(Msg::OpenWork {
        session: SessionId::new("5e55a1c0-0000-4000-8000-000000000099"),
    });
    m.update(Msg::OpenContinue);
    m.update(Msg::PickTool(Agent::Antigravity));
    let t = testkit::example("takeover.offered");
    let id = TakeoverId::new(t["id"].as_str().unwrap());
    let out = m.update(Msg::Continue {
        takeover: id.clone(),
        now: T0,
    });
    let offer = ask_for(&out, id.as_str());
    assert_eq!(
        offer.path,
        format!(
            "/v0/teams/team-acme/repositories/repo-cloud/takeovers/{}",
            id.0
        )
    );
    answer(&mut m, &offer, t);

    let out = m.update(Msg::Event {
        repository: RepositoryId::new("repo-cloud"),
        kind: FeedKind::Takeover.into(),
        entity: id.0.clone(),
        now: T0,
    });
    let read = ask_for(&out, id.as_str());
    assert_eq!(
        read.path,
        format!(
            "/v0/teams/team-acme/repositories/repo-cloud/takeovers/{}",
            id.0
        )
    );

    let out = m.update(Msg::CancelContinue { now: T0 });
    let cancel = ask_for(&out, "/cancel");
    assert_eq!(
        cancel.path,
        format!(
            "/v0/teams/team-acme/repositories/repo-cloud/takeovers/{}/cancel",
            id.0
        )
    );
}

#[test]
fn new_project_modal_creates_project_links_multiple_repos_and_shares() {
    let mut m = AppModel::new(Offset(0));
    let out = m.update(Msg::Connected {
        core_version: "0.1.11".into(),
        compatible: true,
        now: T0,
    });
    answer(
        &mut m,
        &ask_for(&out, "/local/repositories"),
        serde_json::json!({
            "server_time": T0.0,
            "repositories": [
                {
                    "folder": "/Users/ana/Code/billing-api",
                    "is_git": true,
                    "remote": "github.com/acme/billing-api",
                    "repository": {"id": "r1", "name": "billing-api", "home": "machine"}
                },
                {
                    "folder": "/Users/ana/Code/billing-web",
                    "is_git": true,
                    "remote": "github.com/acme/billing-web",
                    "repository": {"id": "r2", "name": "billing-web", "home": "machine"}
                }
            ]
        }),
    );
    answer(
        &mut m,
        &ask_for(&out, "/local/projects"),
        serde_json::json!({"server_time": T0.0, "projects": []}),
    );

    m.update(Msg::OpenNewProject);
    assert!(m.shell_props().new_project.is_some());
    m.update(Msg::SetNewProjectName("Billing Core".into()));
    m.update(Msg::ToggleNewProjectRepo(RepositoryId::new("r1")));
    m.update(Msg::ToggleNewProjectRepo(RepositoryId::new("r2")));
    m.update(Msg::SetNewProjectTeam(Some(TeamId::new("team-acme"))));

    let modal = m.shell_props().new_project.expect("new project modal");
    assert!(modal.can_submit);
    assert_eq!(modal.repos.len(), 2);
    assert_eq!(modal.repos[0].source_label, "github.com/acme/billing-api");

    let out = m.update(Msg::SubmitNewProject {
        project_id: ProjectId::new("p-billing"),
        now: T0,
    });
    let first_ask = ask_for(&out, "/local/repositories/r1/project");
    assert_eq!(
        first_ask
            .body
            .as_ref()
            .and_then(|b| b.get("name"))
            .and_then(serde_json::Value::as_str),
        Some("Billing Core")
    );

    let out = answer(
        &mut m,
        &first_ask,
        serde_json::json!({
            "server_time": T0.0,
            "project": {"id": "p-billing", "name": "Billing Core"},
            "home": "machine",
            "follow": "on",
            "folder": "/Users/ana/rondun/projects/billing-core",
            "folder_state": "ok",
            "counts": {"files": 0, "pending": 0, "incoming": 0, "held_back": 0, "refused": 0, "conflicts": 0},
            "repositories": [{"id": "r1", "name": "billing-api", "home": "machine"}],
            "shortcuts": [],
            "actions": []
        }),
    );
    assert!(
        asks(&out)
            .iter()
            .any(|a| a.path.ends_with("/local/repositories/r2/project")),
        "expected second repo to be attached: {:?}",
        asks(&out)
    );
    // The share is held for its undo, as every share is, and sent when the time is over.
    assert!(
        asks(&out)
            .iter()
            .all(|a| !a.path.ends_with("/local/projects/p-billing/share")),
        "{:?}",
        asks(&out)
    );
    let line = m
        .files_props(T0)
        .undo
        .expect("the line says the share waits");
    assert!(
        line.text.starts_with("Sharing Billing Core with "),
        "{}",
        line.text
    );
    let out = m.update(Msg::Tick {
        now: T0 + crate::undo::UNDO_FOR,
    });
    assert!(
        asks(&out)
            .iter()
            .any(|a| a.path.ends_with("/local/projects/p-billing/share")),
        "expected team share call when a workspace team was selected: {:?}",
        asks(&out)
    );
    assert!(!m.new_project.open);
    assert_eq!(m.screen, Screen::Section(Section::Files));
    assert_eq!(m.files.open.as_ref().map(|p| p.as_str()), Some("p-billing"));
}

/// The core answers late, and the person presses "Create" again: that is the same project, or there
/// would be two. The next dialog makes another one.
#[test]
fn a_project_asked_for_again_after_an_error_is_the_same_one() {
    let mut m = connected(&[]);
    let submit = |m: &mut AppModel, id: &str| {
        let out = m.update(Msg::SubmitNewProject {
            project_id: ProjectId::new(id),
            now: T0,
        });
        let ask = ask_for(&out, "/local/repositories/r1/project");
        let project = ask.body.as_ref().unwrap()["project"].clone();
        (ask, project.as_str().unwrap().to_owned())
    };
    let open = |m: &mut AppModel| {
        m.update(Msg::OpenNewProject);
        m.update(Msg::SetNewProjectName("Shop".into()));
        m.update(Msg::ToggleNewProjectRepo(RepositoryId::new("r1")));
    };
    let late = |m: &mut AppModel, ask: &Ask| {
        m.update(Msg::Answer {
            id: ask.id,
            status: 503,
            body: serde_json::json!({"error": {"code": "unavailable", "message": "This takes long."}}),
            now: T0,
        });
    };
    open(&mut m);
    let (ask, first) = submit(&mut m, "p-1");
    late(&mut m, &ask);
    assert_eq!(m.new_project.error.as_deref(), Some("This takes long."));
    let (again, second) = submit(&mut m, "p-2");
    assert_eq!((first.as_str(), second.as_str()), ("p-1", "p-1"));

    // Closed and opened again while that is on its way: its answer isn't about this dialog.
    m.update(Msg::CloseNewProject);
    open(&mut m);
    late(&mut m, &again);
    assert_eq!(m.new_project.error, None);
    let (_, next) = submit(&mut m, "p-3");
    assert_eq!(next, "p-3");

    // The same for a project that starts with a folder.
    m.update(Msg::CloseNewProject);
    m.update(Msg::OpenNewProject);
    m.update(Msg::SetNewProjectName("Notes".into()));
    m.update(Msg::TrackFolderForNewProject { now: T0 });
    m.update(Msg::SetAddRepoFolder("/work/notes".into()));
    m.update(Msg::SubmitAddRepo { now: T0 });
    let mut sent = |id: &str| {
        let out = m.update(Msg::SubmitNewProject {
            project_id: ProjectId::new(id),
            now: T0,
        });
        let ask = ask_for(&out, "/repositories/add");
        late(&mut m, &ask);
        ask.body.unwrap()["project"].clone()
    };
    assert_eq!((sent("p-4"), sent("p-5")), ("p-4".into(), "p-4".into()));
}

/// The system asks the person about a folder while the app looks for repositories. The dialog is
/// closed and opened again: the same search goes on, and its answer is shown. Before, a second one
/// was sent, the core refused it, and the answer to the first was dropped as old.
#[test]
fn one_search_for_repositories_goes_on_while_the_dialog_is_closed() {
    let mut m = connected(&[]);
    m.update(Msg::OpenNewProject);
    let out = m.update(Msg::TrackFolderForNewProject { now: T0 });
    let scan = ask_for(&out, "/repositories/scan");
    m.update(Msg::CloseAddRepo);
    let out = m.update(Msg::TrackFolderForNewProject { now: T0 });
    assert_eq!(asks_ending(&out, "/repositories/scan"), 0);
    let folder = serde_json::json!({
        "folder": "/Users/ana/Code/shop", "name": "shop", "root_key": "k1", "is_git": true, "already_tracked": false,
    });
    answer(
        &mut m,
        &scan,
        serde_json::json!({"server_time": T0.0, "folders": [folder]}),
    );
    let shown = m.shell_props().add_repo.unwrap();
    assert_eq!((shown.scanning, shown.scanned.len()), (false, 1));

    // A search that fails says why, and the person can look again.
    m.update(Msg::CloseAddRepo);
    let out = m.update(Msg::TrackFolderForNewProject { now: T0 });
    m.update(Msg::Answer {
        id: ask_for(&out, "/repositories/scan").id,
        status: 503,
        body: serde_json::json!({"error": {"code": "unavailable", "message": "This takes long."}}),
        now: T0,
    });
    let failed = m.shell_props().add_repo.unwrap();
    assert_eq!(failed.scan_failed.as_deref(), Some("This takes long."));
    let out = m.update(Msg::ScanRepositories { now: T0 });
    ask_for(&out, "/repositories/scan");
    let again = m.shell_props().add_repo.unwrap();
    assert!(again.scanning && again.scan_failed.is_none());
}

#[test]
fn new_project_modal_filters_suggests_name_and_warns_on_moves() {
    use crate::app::NewProjectRepoFilter;

    let mut m = AppModel::new(Offset(0));
    let out = m.update(Msg::Connected {
        core_version: "0.1.11".into(),
        compatible: true,
        now: T0,
    });
    answer(
        &mut m,
        &ask_for(&out, "/local/repositories"),
        serde_json::json!({
            "server_time": T0.0,
            "repositories": [
                {
                    "folder": "/Users/ana/Code/lignun",
                    "is_git": true,
                    "repository": {"id": "r-local-git", "name": "lignun", "home": "machine"}
                },
                {
                    "folder": "/Users/ana/Documents/notes",
                    "is_git": false,
                    "repository": {"id": "r-folder", "name": "notes", "home": "machine"}
                },
                {
                    "folder": "/Users/ana/Code/cloud",
                    "is_git": true,
                    "remote": "github.com/acme/cloud",
                    "repository": {"id": "r-cloud", "name": "cloud", "home": "machine"}
                },
                {
                    "folder": "/Users/ana/Code/hushrun",
                    "is_git": true,
                    "remote": "github.com/acme/hushrun",
                    "repository": {"id": "r-hushrun", "name": "hushrun", "home": "machine"}
                }
            ]
        }),
    );
    answer(
        &mut m,
        &ask_for(&out, "/local/projects"),
        serde_json::json!({
            "server_time": T0.0,
            "projects": [
                {
                    "project": {"id": "p-hushrun", "name": "hushrun"},
                    "home": "machine",
                    "follow": "on",
                    "folder": "/Users/ana/rondun/projects/hushrun",
                    "folder_state": "ok",
                    "counts": {"files": 0, "pending": 0, "incoming": 0, "held_back": 0, "refused": 0, "conflicts": 0},
                    "repositories": [
                        {"id": "r-cloud", "name": "cloud", "home": "machine"},
                        {"id": "r-hushrun", "name": "hushrun", "home": "machine"}
                    ],
                    "shortcuts": [],
                    "actions": []
                }
            ]
        }),
    );

    m.update(Msg::OpenNewProject);
    let modal = m.shell_props().new_project.expect("open");
    assert_eq!(modal.total_repos, 4);
    assert_eq!(modal.available_count, 2);
    assert_eq!(modal.assigned_count, 2);
    assert_eq!(modal.preview_workspace, "Local only");
    assert_eq!(
        modal.repos[0].source_label,
        "No remote · /Users/ana/Code/lignun"
    );
    assert_eq!(modal.repos[1].source_label, "/Users/ana/Documents/notes");
    assert!(!modal.can_submit);

    // Picking an already tracked folder uses the same repository and suggestion.
    for _ in 0..2 {
        m.update(Msg::TrackFolderForNewProject { now: T0 });
        m.update(Msg::SetAddRepoFolder("/Users/ana/Code/lignun".into()));
        assert!(m.update(Msg::SubmitAddRepo { now: T0 }).is_empty());
    }
    assert_eq!(
        m.new_project.selected_repos,
        [RepositoryId::new("r-local-git")]
    );
    assert!(m.new_project.folder.is_none());
    let modal = m.shell_props().new_project.expect("open");
    assert_eq!(modal.suggested_name.as_deref(), Some("lignun"));
    assert_eq!(modal.move_warning, None);

    // Typing a mixed-case name computes `saved_name` and clears the suggestion.
    m.update(Msg::SetNewProjectName("Mobile App".into()));
    let modal = m.shell_props().new_project.expect("open");
    assert_eq!(modal.saved_name, "Mobile App");
    assert_eq!(modal.suggested_name, None);
    assert_eq!(modal.footer_hint, "1 repo · stays on this computer");

    // Picking assigned repos surfaces a move warning.
    m.update(Msg::ToggleNewProjectRepo(RepositoryId::new("r-cloud")));
    let modal = m.shell_props().new_project.expect("open");
    assert_eq!(
        modal.move_warning.as_deref(),
        Some("Moves cloud out of hushrun · existing files stay")
    );
    m.update(Msg::ToggleNewProjectRepo(RepositoryId::new("r-cloud")));
    m.update(Msg::ToggleNewProjectRepo(RepositoryId::new("r-hushrun")));
    let modal = m.shell_props().new_project.expect("open");
    assert_eq!(
        modal.move_warning.as_deref(),
        Some("Moves hushrun out of project hushrun · existing files stay")
    );
    m.update(Msg::ToggleNewProjectRepo(RepositoryId::new("r-cloud")));
    let modal = m.shell_props().new_project.expect("open");
    assert_eq!(
        modal.move_warning.as_deref(),
        Some("Moves 2 repos out of hushrun · existing files stay")
    );

    // Filter tabs and search narrow `repos` while preserving counts and selection chips.
    m.update(Msg::SetNewProjectFilter(NewProjectRepoFilter::Available));
    let modal = m.shell_props().new_project.expect("open");
    assert_eq!(modal.repos.len(), 2);
    assert_eq!(modal.selected_count, 3);
    assert_eq!(modal.selected_chips.len(), 3);

    m.update(Msg::SetNewProjectFilter(NewProjectRepoFilter::Assigned));
    m.update(Msg::SetNewProjectQuery("acme/cloud".into()));
    let modal = m.shell_props().new_project.expect("open");
    assert_eq!(modal.repos.len(), 1);
    assert_eq!(modal.repos[0].id, "r-cloud");

    // Reopening resets query and filter.
    m.update(Msg::OpenNewProject);
    let modal = m.shell_props().new_project.expect("reopened");
    assert!(modal.query.is_empty());
    assert_eq!(modal.filter, NewProjectRepoFilter::All);
    assert_eq!(modal.selected_count, 0);
}

#[test]
fn open_settings_repositories_selects_repositories_tab() {
    let mut m = AppModel::new(Offset(0));
    m.update(Msg::Connected {
        core_version: "0.1.11".into(),
        compatible: true,
        now: T0,
    });
    let out = m.update(Msg::OpenSettingsRepositories { now: T0 });
    assert_eq!(m.screen, Screen::Section(Section::Settings));
    assert_eq!(m.settings_tab, SettingsTab::Repositories);
    assert!(
        asks(&out)
            .iter()
            .any(|a| a.path.ends_with("/local/repositories"))
    );
    assert!(
        asks(&out)
            .iter()
            .any(|a| a.path.ends_with("/local/projects"))
    );
}

fn ledger_with(state: &str) -> serde_json::Value {
    serde_json::json!({
        "server_time": T0.0,
        "weeks": [],
        "loops": [{"session": "sess-a", "state": state, "signal": "same_test_failing"}]
    })
}

/// What the Sessions screen shows of a session: its loop warning, and whether a card offers to
/// continue it.
struct Shown {
    loop_warning: Option<crate::saved::LoopWarningProps>,
    can_continue: bool,
}

fn row_of(m: &AppModel, id: &str) -> Shown {
    let groups = m.now_props(T0).groups;
    if let Some(c) = groups
        .iter()
        .flat_map(|g| &g.cards)
        .find(|c| c.session.as_deref() == Some(id))
    {
        return Shown {
            loop_warning: c.loop_warning.clone(),
            can_continue: c
                .answers
                .iter()
                .any(|a| matches!(a.action, crate::props::Action::QuickContinue { .. })),
        };
    }
    let l = groups
        .iter()
        .flat_map(|g| &g.lines)
        .find(|l| l.session == id)
        .expect("the row");
    Shown {
        loop_warning: l.loop_warning.clone(),
        can_continue: false,
    }
}

#[test]
fn a_looping_session_row_offers_pause_and_save() {
    let mut m = connected_with_ledger(&[("working", "sess-a")], ledger_with("warned"));
    let w = row_of(&m, "sess-a").loop_warning.expect("a loop warning");
    assert!(
        w.line
            .ends_with("may be going in circles: the same test failed 3 times."),
        "{}",
        w.line
    );
    assert!(!w.busy);

    let out = m.update(Msg::PauseAndSave {
        session: SessionId::new("sess-a"),
        now: T0,
    });
    let pause = ask_for(&out, "/local/sessions/sess-a/pause-and-save");
    assert_eq!(pause.method, Method::Post);
    assert!(row_of(&m, "sess-a").loop_warning.unwrap().busy);
    // Pressed again while busy: nothing is sent twice.
    let again = m.update(Msg::PauseAndSave {
        session: SessionId::new("sess-a"),
        now: T0,
    });
    assert!(asks(&again).is_empty());

    // The core answers: still busy until a read asked after it shows the move.
    let out = answer(
        &mut m,
        &pause,
        serde_json::json!({"server_time": T0.0, "session": "sess-a", "state": "paused", "signal": null}),
    );
    let read = ask_for(&out, "/local/ledger");
    assert!(row_of(&m, "sess-a").loop_warning.unwrap().busy);
    answer(&mut m, &read, ledger_with("paused"));
    assert_eq!(row_of(&m, "sess-a").loop_warning, None);
}

#[test]
fn a_refused_loop_action_says_why_and_reads_again() {
    let mut m = connected_with_ledger(&[("working", "sess-a")], ledger_with("warned"));
    let out = m.update(Msg::DismissLoop {
        session: SessionId::new("sess-a"),
        now: T0,
    });
    let dismiss = ask_for(&out, "/local/sessions/sess-a/loop/dismiss");
    let out = m.update(Msg::Answer {
        id: dismiss.id,
        status: 409,
        body: serde_json::json!({"error": {"code": "wrong_state", "message": "This can't be done in its current state."}}),
        now: T0,
    });
    ask_for(&out, "/local/ledger");
    let w = row_of(&m, "sess-a").loop_warning.unwrap();
    assert!(!w.busy);
    assert!(w.error.is_some());
}

#[test]
fn non_working_sessions_never_show_a_loop_warning() {
    let m = connected_with_ledger(&[("waiting", "sess-a")], ledger_with("warned"));
    assert_eq!(row_of(&m, "sess-a").loop_warning, None);
}

#[test]
fn share_counts_shows_only_in_a_pilot_and_saves_the_choice() {
    let mut m = connected(&[("working", "a")]);
    assert_eq!(m.settings_props(T0).share_counts, None);
    let out = m.update(Msg::SetContinueWith {
        choice: ContinueWith::Ask,
        now: T0,
    });
    let save = ask_for(&out, "/local/settings");
    answer(
        &mut m,
        &save,
        serde_json::json!({
            "version": 2,
            "continue_with": "ask",
            "team_features": "off",
            "share_counts": "off",
            "pilot_phase": "baseline"
        }),
    );
    assert_eq!(m.settings_props(T0).share_counts, Some(false));
    let out = m.update(Msg::SetShareCounts { on: true, now: T0 });
    let save = ask_for(&out, "/local/settings");
    let body = save.body.expect("a change");
    assert_eq!(body["share_counts"], "on");
    assert_eq!(body["seen_version"], 2);
}

#[test]
fn the_app_asks_for_notifications_once_and_a_denial_keeps_the_stop_in_view() {
    use crate::notifications::NotificationAnswer;
    let mut m = AppModel::new(Offset(0));
    let mut first = Vec::new();
    m.ask_notifications(&mut first);
    assert_eq!(first, [Out::AskNotifications]);
    let mut again = Vec::new();
    m.ask_notifications(&mut again);
    assert!(again.is_empty(), "asked once per run");
    assert!(
        !m.settings_props(T0).notifications_off,
        "no verdict before the answer"
    );
    m.update(Msg::NotificationAccess(NotificationAnswer::Denied));
    let p = m.settings_props(T0);
    assert!(p.notifications_off);
    assert!(
        p.notifications
            .contains("Stops still show in Now and on the menu bar icon")
    );
    assert!(m.tools_props(T0).settings[0].starts_with("Notifications: off"));
    // A late second answer doesn't change what the person was told.
    m.update(Msg::NotificationAccess(NotificationAnswer::Allowed));
    assert!(m.settings_props(T0).notifications_off);
}

fn settings_with_phase(phase: &str) -> serde_json::Value {
    serde_json::json!({
        "version": 3,
        "continue_with": "codex",
        "team_features": "off",
        "share_counts": "on",
        "pilot_phase": phase
    })
}

#[test]
fn baseline_phase_hides_the_continue_action_but_counts_stops() {
    // A stop in the baseline week: notified and shown as needing the person, with no Continue.
    let mut m = AppModel::new(Offset(0));
    let out = m.update(Msg::Connected {
        core_version: "0.1.12".into(),
        compatible: true,
        now: T0,
    });
    answer(
        &mut m,
        &ask_for(&out, "/local/settings"),
        settings_with_phase("baseline"),
    );
    let stop = serde_json::json!({
        "server_time": T0.0,
        "stops": [{
            "id": "stop-1",
            "session": "sess-a",
            "repository": "r1",
            "agent": "claude-code",
            "kind": "limit",
            "state": "open",
            "stopped_at": T0.0,
            "notified_at": null,
            "ended_at": null,
            "takeover": null
        }]
    });
    let notified = answer(&mut m, &ask_for(&out, "/local/stops"), stop);
    assert!(
        notified.iter().any(|o| matches!(
            o,
            Out::Notify { tag, action: None, .. } if tag == "session:sess-a"
        )),
        "a notification without a Continue action, got {notified:?}"
    );
    assert!(!m.offers_continue());
    // An old Continue press does nothing.
    let pressed = m.update(Msg::QuickContinue {
        session: SessionId::new("sess-a"),
        tool: None,
        now: T0,
    });
    assert!(asks(&pressed).is_empty());

    // The row of a stopped session: no Continue in the baseline week, Continue after it.
    let mut m = connected(&[("stopped", "a")]);
    let out = m.update(Msg::SetContinueWith {
        choice: ContinueWith::Codex,
        now: T0,
    });
    answer(
        &mut m,
        &ask_for(&out, "/local/settings"),
        settings_with_phase("baseline"),
    );
    assert!(!row_of(&m, "a").can_continue);
    assert!(m.menu(T0).rows.iter().all(|r| r.continue_action.is_none()));
    let out = m.update(Msg::SetContinueWith {
        choice: ContinueWith::Codex,
        now: T0,
    });
    answer(
        &mut m,
        &ask_for(&out, "/local/settings"),
        settings_with_phase("continue"),
    );
    assert!(row_of(&m, "a").can_continue);
    assert!(m.menu(T0).rows.iter().any(|r| r.continue_action.is_some()));
}

#[test]
fn the_restatement_question_is_asked_once_and_waits_for_the_core() {
    let ledger = |ungraded: &[&str]| serde_json::json!({"server_time": T0.0, "weeks": [], "loops": [], "ungraded": ungraded});
    let mut m = connected_with_ledger(&[("working", "a")], ledger(&["take-1"]));
    let g = m.now_props(T0).grade.expect("the question");
    assert_eq!(g.question, "Did the restatement list what you said?");
    assert_eq!(
        g.answers
            .iter()
            .map(|(w, _)| w.as_str())
            .collect::<Vec<_>>(),
        ["right", "partly", "wrong"]
    );
    let out = m.update(Msg::GradeRestatement {
        takeover: api::TakeoverId::new("take-1"),
        grade: rules::ledger::RestatementGrade::Partly,
        now: T0,
    });
    let grade = ask_for(&out, "/local/takeovers/take-1/grade");
    assert_eq!(grade.body.as_ref().unwrap()["grade"], "partly");
    assert!(m.now_props(T0).grade.unwrap().busy);
    // Pressed twice: sent once.
    let again = m.update(Msg::GradeRestatement {
        takeover: api::TakeoverId::new("take-1"),
        grade: rules::ledger::RestatementGrade::Right,
        now: T0,
    });
    assert!(asks(&again).is_empty());
    let out = answer(&mut m, &grade, ledger(&[]));
    let read = ask_for(&out, "/local/ledger");
    assert!(m.now_props(T0).grade.unwrap().busy);
    answer(&mut m, &read, ledger(&[]));
    assert_eq!(m.now_props(T0).grade, None);
}

#[test]
fn report_to_owner_opens_a_mail_with_no_session_content() {
    let mut m = connected(&[("working", "a")]);
    let out = m.update(Msg::ReportToOwner);
    let Some(Out::OpenUrl(url)) = out.first() else {
        panic!("{out:?}")
    };
    assert!(url.starts_with("mailto:?subject="));
    assert!(!url.contains("sess-") && !url.contains("/work"));
}

/// A session's plan with one step, as the core answers `local_session_plan`.
fn session_plan(session: &str, step: &str) -> serde_json::Value {
    serde_json::json!({
        "server_time": T0.0,
        "session": session,
        "steps": [{"text": "Ship it", "status": step}],
    })
}

fn session_workspace(session: &str) -> serde_json::Value {
    serde_json::json!({"server_time": T0.0, "session": session, "workspaces": [], "activity": []})
}

/// A connected model with the screen of session `s1` open, its plan and workspace shown.
fn with_open_work() -> AppModel {
    let mut m = connected(&[("working", "s1")]);
    let out = m.update(Msg::OpenWork {
        session: SessionId::new("s1"),
    });
    answer(
        &mut m,
        &ask_for(&out, "/sessions/s1/plan"),
        session_plan("s1", "pending"),
    );
    answer(
        &mut m,
        &ask_for(&out, "/sessions/s1/workspace"),
        session_workspace("s1"),
    );
    m
}

fn open_step(m: &AppModel) -> Option<String> {
    let Screen::Work(w) = &m.screen else {
        return None;
    };
    w.plan
        .data()
        .and_then(|p| p.steps.first())
        .map(|s| s.status.as_str().to_owned())
}

#[test]
fn the_open_sessions_plan_is_read_again_on_its_events() {
    let mut m = with_open_work();
    assert_eq!(open_step(&m).as_deref(), Some("pending"));
    let repo = m.boards.keys().next().unwrap().clone();
    let out = m.update(Msg::Event {
        repository: repo,
        kind: FeedKind::Session.into(),
        entity: "s1".into(),
        now: T0,
    });
    ask_for(&out, "/sessions/s1/workspace");
    let read = ask_for(&out, "/sessions/s1/plan");
    // What was shown stays until the new answer.
    assert_eq!(open_step(&m).as_deref(), Some("pending"));
    answer(&mut m, &read, session_plan("s1", "done"));
    assert_eq!(open_step(&m).as_deref(), Some("done"));
    // Another repository's event is not about this session.
    let other = m.update(Msg::Event {
        repository: RepositoryId::new("another"),
        kind: FeedKind::Session.into(),
        entity: "x".into(),
        now: T0,
    });
    assert!(
        asks(&other)
            .iter()
            .all(|a| !a.path.contains("/sessions/s1/"))
    );
}

#[test]
fn the_open_sessions_plan_is_read_again_on_the_poll_and_never_twice_at_once() {
    let mut m = with_open_work();
    let later = T0 + Millis(POLL_EVERY_MS);
    let out = m.update(Msg::Tick { now: later });
    ask_for(&out, "/sessions/s1/plan");
    ask_for(&out, "/sessions/s1/workspace");
    // Still unanswered at the next poll: not asked again.
    let next = m.update(Msg::Tick {
        now: later + Millis(POLL_EVERY_MS),
    });
    assert!(
        asks(&next)
            .iter()
            .all(|a| !a.path.contains("/sessions/s1/"))
    );
    // No session screen, no read.
    let mut m = connected(&[("working", "s1")]);
    let out = m.update(Msg::Tick { now: later });
    assert!(asks(&out).iter().all(|a| !a.path.contains("/sessions/s1/")));
}

#[test]
fn a_files_event_reads_the_plans_and_the_open_sessions_plan_again() {
    let mut m = with_open_work();
    let out = m.update(Msg::FilesChanged {
        project: ProjectId::new("p1"),
        now: T0,
    });
    ask_for(&out, "/local/plans");
    let read = ask_for(&out, "/sessions/s1/plan");
    answer(&mut m, &read, session_plan("s1", "in_progress"));
    assert_eq!(open_step(&m).as_deref(), Some("in_progress"));
}

fn core_is_back(m: &mut AppModel) -> Vec<Out> {
    m.update(Msg::Connected {
        core_version: "0.1.0".into(),
        compatible: true,
        now: T0,
    })
}

fn asks_ending(out: &[Out], path_end: &str) -> usize {
    asks(out)
        .iter()
        .filter(|a| a.path.ends_with(path_end))
        .count()
}

#[test]
fn a_session_opened_while_the_core_was_away_is_read_when_it_is_back() {
    let mut m = connected(&[("working", "s1")]);
    m.update(Msg::Disconnected { now: T0 });
    // The link can't send these: the core is away.
    m.update(Msg::OpenWork {
        session: SessionId::new("s1"),
    });
    let out = core_is_back(&mut m);
    assert_eq!(asks_ending(&out, "/sessions/s1/plan"), 1);
    assert_eq!(asks_ending(&out, "/sessions/s1/workspace"), 1);
    answer(
        &mut m,
        &ask_for(&out, "/sessions/s1/plan"),
        session_plan("s1", "done"),
    );
    answer(
        &mut m,
        &ask_for(&out, "/sessions/s1/workspace"),
        session_workspace("s1"),
    );
    assert_eq!(open_step(&m).as_deref(), Some("done"));
    let Screen::Work(w) = &m.screen else {
        panic!("the session's screen")
    };
    assert!(w.workspace.data().is_some());
    assert_eq!(m.pending(), asks(&out).len() - 2, "nothing waits unsent");
}

fn model_with_plans() -> AppModel {
    let mut m = connected(&[]);
    let out = m.update(Msg::Show {
        section: Section::Plans,
        now: T0,
    });
    let plan = |n: u32, title: &str, steps: (u32, u32), session: Option<&str>| {
        serde_json::json!({
            "project": {"id": "p1", "name": "shop"},
            "file": format!("f{n}"),
            "path": format!("plans/{n}.md"),
            "title": title,
            "visibility": "team",
            "summary": {
                "done": steps.0,
                "in_progress": 0,
                "pending": steps.1,
                "dropped": 0,
                "current_step": null
            },
            "session": session,
            "agents": [],
            "changed_at": T0.0
        })
    };
    answer(
        &mut m,
        &ask_for(&out, "/local/plans"),
        serde_json::json!({"server_time": T0.0, "plans": [
            plan(1, "Q3 rollout", (0, 6), None),
            // Its session is on no board any more: the plan can be started again.
            plan(2, "Coupon field", (2, 3), Some("s-gone")),
            plan(3, "Webhook retries", (5, 0), None),
            // No list of steps: not started either.
            plan(4, "Search", (0, 0), None),
        ]}),
    );
    m
}

#[test]
fn plans_search_matches_across_fields_before_grouping() {
    let mut m = model_with_plans();
    m.update(Msg::SetPlansSearch("SHOP   coupon 2.md".into()));
    let props = m.plans_props(T0);
    assert_eq!(props.groups.len(), 1);
    assert_eq!(props.groups[0].rows.len(), 1);
    assert_eq!(props.groups[0].rows[0].title, "Coupon field");
    m.update(Msg::SetPlansSearch("absent".into()));
    let props = m.plans_props(T0);
    assert!(props.groups.is_empty() && props.empty.is_none());
    m.update(Msg::SetPlansSearch("  ".into()));
    assert_eq!(
        m.plans_props(T0)
            .groups
            .iter()
            .map(|g| g.rows.len())
            .sum::<usize>(),
        4
    );
}

#[test]
fn a_plan_no_session_works_on_offers_start_with_the_default_provider() {
    let m = model_with_plans();
    let props = m.plans_props(T0);
    let row = |title: &str| {
        props
            .groups
            .iter()
            .flat_map(|g| &g.rows)
            .find(|r| r.title == title)
            .unwrap_or_else(|| panic!("no plan {title}"))
    };
    let start = |title: &str| {
        let button = row(title).button.clone();
        button.map(|b| (b.primary, b.spoken, b.agent.unwrap_or_default()))
    };
    let tool = m.default_plan_provider();
    let (tool, word) = (tool.label(), tool.as_str().to_owned());
    for title in ["Q3 rollout", "Search"] {
        let spoken = format!("Start {title} with {tool}");
        assert_eq!(start(title), Some((false, spoken, word.clone())));
    }
    // It has begun, so it goes on in a new session.
    let spoken = format!("Continue Coupon field in a new {tool} session");
    assert_eq!(start("Coupon field"), Some((false, spoken, word)));
    // Every step is done: nothing to start.
    assert_eq!(start("Webhook retries"), None);
}

#[test]
fn what_was_asked_while_the_core_was_away_is_sent_when_it_is_back() {
    let mut m = connected(&[]);
    m.update(Msg::Disconnected { now: T0 });
    m.update(Msg::OpenNewProject);
    let away = m.update(Msg::TrackFolderForNewProject { now: T0 });
    let scan = ask_for(&away, "/repositories/scan");
    m.update(Msg::Show {
        section: Section::Plans,
        now: T0,
    });
    assert!(m.add_repo.scanned.is_waiting() && m.plans.is_waiting());
    let out = core_is_back(&mut m);
    // The same request, under its generation: its answer lands where it was asked.
    assert_eq!(ask_for(&out, "/repositories/scan"), scan);
    assert_eq!(asks_ending(&out, "/local/plans"), 1);
    answer(
        &mut m,
        &scan,
        serde_json::json!({"server_time": T0.0, "folders": []}),
    );
    assert!(m.add_repo.scanned.data().is_some());
    answer(
        &mut m,
        &ask_for(&out, "/local/plans"),
        serde_json::json!({"server_time": T0.0, "plans": []}),
    );
    assert!(!m.plans.is_waiting());
    // A second return of the core sends nothing of it again.
    m.update(Msg::Disconnected { now: T0 });
    let again = core_is_back(&mut m);
    assert_eq!(asks_ending(&again, "/repositories/scan"), 0);
}

#[test]
fn what_was_asked_before_the_core_first_answered_is_sent_once() {
    let mut m = AppModel::new(Offset(0));
    m.update(Msg::Show {
        section: Section::Tools,
        now: T0,
    });
    m.update(Msg::Show {
        section: Section::Plans,
        now: T0,
    });
    let out = core_is_back(&mut m);
    // Connecting reads the tools itself: the older request is dropped, not sent beside it.
    assert_eq!(asks_ending(&out, "/local/tools"), 1);
    assert_eq!(asks_ending(&out, "/local/plans"), 1);
    assert_eq!(m.pending(), asks(&out).len());
}

/// Reads the account with `read` as the command's answer.
fn account_read(m: &mut AppModel, read: api::local::AccountAnswer) {
    let mut out = Vec::new();
    m.read_account(&mut out);
    let [Out::ReadAccount { generation }] = out.as_slice() else {
        panic!("{out:?}");
    };
    m.update(Msg::AccountRead {
        generation: *generation,
        read: Ok(read),
        failed: None,
    });
}

#[test]
fn the_team_filter_ends_with_the_sign_in() {
    let me: api::requests::MeAnswer = serde_json::from_value(testkit::example("me")).unwrap();
    let team = me.teams[0].id.clone();
    let signed_in = || api::local::AccountAnswer::SignedIn {
        server: "https://sync.example.com".into(),
        me: me.clone(),
    };
    let mut m = connected(&[("working", "a")]);
    account_read(&mut m, signed_in());
    m.update(Msg::SelectTeam(Some(team.clone())));
    assert_eq!(m.shell_props().active_team_name, "Acme");

    // The server didn't answer: nothing is known, the filter stays.
    account_read(
        &mut m,
        api::local::AccountAnswer::NoAnswer {
            server: "https://sync.example.com".into(),
            why: "timed out".into(),
        },
    );
    assert_eq!(m.workspace_filter, WorkspaceFilter::Team(team.clone()));

    // Signed out: the header names no team, so the list isn't cut to one either.
    account_read(&mut m, api::local::AccountAnswer::SignedOut);
    assert_eq!(m.workspace_filter, WorkspaceFilter::All);
    assert_eq!(m.shell_props().active_team_name, "Local workspace");
    assert_eq!(m.filtered_rows().len(), m.rows().len());

    // Signed in again but no longer in the team that was picked: the same.
    account_read(&mut m, signed_in());
    m.update(Msg::SelectTeam(Some(team.clone())));
    let mut without = me.clone();
    without.teams.clear();
    account_read(
        &mut m,
        api::local::AccountAnswer::SignedIn {
            server: "https://sync.example.com".into(),
            me: without,
        },
    );
    assert_eq!(m.workspace_filter, WorkspaceFilter::All);

    // "Local only" is no team's filter: it stays through a sign-out.
    m.update(Msg::SelectLocalWorkspace);
    account_read(&mut m, api::local::AccountAnswer::SignedOut);
    assert_eq!(m.workspace_filter, WorkspaceFilter::LocalOnly);
}

#[test]
fn a_board_that_never_answered_doesnt_hide_the_other_boards_rows() {
    let mut m = connected(&[("working", "a")]);
    // A second repository whose board fails every time (a team the server no longer has).
    let broken = RepositoryId::new("broken");
    let failed = Failure {
        message: "The server didn't answer.".into(),
        code: None,
        status: 502,
    };
    m.boards.insert(
        broken.clone(),
        Load::Idle.request(900, T0).answer(900, Err(failed), T0),
    );
    let look = m.now_props(T0).look;
    assert!(!look.loading);
    assert!(look.failed.is_some());
    // The poll asks for it again. The rows of the board that answered stay, and the list
    // still says what failed.
    let later = T0 + Millis(POLL_EVERY_MS);
    let out = m.update(Msg::Tick { now: later });
    ask_for(&out, "/repositories/broken/board");
    assert!(m.boards[&broken].is_waiting());
    let now = m.now_props(later);
    assert!(!now.look.loading, "one board that never answered: {now:?}");
    assert!(now.look.failed.is_some());
    assert_eq!(
        now.groups
            .iter()
            .map(|g| g.cards.len() + g.lines.len())
            .sum::<usize>(),
        1
    );

    // A board read for the first time, beside one that answered: no grey shapes either.
    let fresh = RepositoryId::new("fresh");
    m.boards.insert(fresh, Load::Idle.request(901, later));
    m.boards.remove(&broken);
    assert_eq!(m.now_props(later).look, crate::props::LookProps::default());
    // With no board answered yet, the list is loading.
    let first = m.boards.keys().next().unwrap().clone();
    m.boards.insert(first, Load::Idle.request(902, later));
    assert!(m.now_props(later).look.loading);
}

#[test]
fn a_rows_short_time_has_hours_and_days_and_an_ended_row_its_date() {
    let mut m = connected(&[("working", "live"), ("ended", "done")]);
    let last = m
        .rows()
        .into_iter()
        .find(|r| r.session.as_str() == "live")
        .unwrap()
        .last_event_at;
    let short = |after: Millis| {
        m.now_props(last + after)
            .groups
            .into_iter()
            .flat_map(|g| g.lines)
            .find(|r| r.session == "live")
            .expect("the live row")
            .short_time
    };
    assert_eq!(short(Millis(40_000)), "40s");
    assert_eq!(short(Millis::minutes(12)), "12m");
    assert_eq!(short(Millis::hours(2) + Millis::minutes(5)), "2h 5m");
    assert_eq!(short(Millis::hours(50)), "2d 2h");
    // The example ended at 11:59 on 2026-12-13.
    for (hours, label) in [(0, "Today"), (24, "Yesterday"), (48, "2026-12-13")] {
        let history = m.history_props(T0 + Millis::hours(hours));
        assert_eq!(history.days[0].label, label);
        assert_eq!(history.days[0].rows[0].short_time, "11:59");
        assert!(!history.days[0].rows[0].can_continue);
    }
    let row = &m.history_props(T0).days[0].rows[0];
    let query = format!("  {} {}  ", row.project, row.tool).to_uppercase();
    m.update(Msg::SetHistorySearch(query));
    assert_eq!(m.history_props(T0).days.len(), 1);
    m.update(Msg::SetHistorySearch("unmatched-session".into()));
    let filtered = m.history_props(T0);
    assert!(filtered.days.is_empty());
    assert_eq!(filtered.history_count, 1);
    assert!(filtered.empty.is_none());
    m.update(Msg::SetHistorySearch(String::new()));
    assert_eq!(m.history_props(T0).days.len(), 1);
}

#[test]
fn choosing_a_folder_preserves_the_draft_and_cannot_create_a_plan() {
    let mut m = connected(&[]);
    m.update(Msg::OpenNewProject);
    m.update(Msg::SetNewProjectName("Shop".into()));
    m.update(Msg::ToggleNewProjectRepo(RepositoryId::new("existing")));
    m.update(Msg::TrackFolderForNewProject { now: T0 });
    assert!(m.shell_props().new_project.is_none());
    m.update(Msg::SetAddRepoFolder("/Users/ana/Code/shop".into()));
    m.update(Msg::OpenNewPlan {
        project: None,
        title: None,
        now: T0,
    });
    assert!(!m.new_plan.open);
    assert!(
        m.update(Msg::CreateNewPlan {
            launch: true,
            now: T0
        })
        .is_empty()
    );
    assert!(
        m.update(Msg::SubmitNewProject {
            project_id: ProjectId::new("p"),
            now: T0
        })
        .is_empty()
    );
    m.update(Msg::DismissOverlay);
    assert!(m.new_project.folder.is_none());
    assert_eq!(m.shell_props().new_project.unwrap().name, "Shop");
    assert!(m.update(Msg::SubmitAddRepo { now: T0 }).is_empty());
    m.update(Msg::TrackFolderForNewProject { now: T0 });
    m.update(Msg::SetAddRepoFolder("/Users/ana/Code/shop".into()));
    m.update(Msg::SubmitAddRepo { now: T0 });
    assert_eq!(m.shell_props().new_project.unwrap().selected_count, 2);
    m.update(Msg::ClearNewProjectFolder);
    assert_eq!(m.shell_props().new_project.unwrap().selected_count, 1);
}

fn signed_in_with(teams: &[&str]) -> api::local::AccountAnswer {
    let mut me: api::requests::MeAnswer = serde_json::from_value(testkit::example("me")).unwrap();
    me.person.name = "Ana".into();
    let team = me.teams[0].clone();
    me.teams = teams
        .iter()
        .map(|n| api::views::TeamView {
            id: api::TeamId::new(*n),
            name: (*n).into(),
            ..team.clone()
        })
        .collect();
    api::local::AccountAnswer::SignedIn {
        server: "https://sync.example.com".into(),
        me,
    }
}

fn account_asked(out: &[Out]) -> Vec<u64> {
    out.iter()
        .filter_map(|o| match o {
            Out::ReadAccount { generation } => Some(*generation),
            _ => None,
        })
        .collect()
}

fn team_names(m: &AppModel) -> Vec<String> {
    m.account
        .signed_in()
        .map(|me| me.teams.iter().map(|t| t.name.clone()).collect())
        .unwrap_or_default()
}

/// A team made on the web shows without opening Settings: the account is read again on the
/// clock, every minute, not at every board poll.
#[test]
fn the_account_is_read_again_every_minute_while_signed_in() {
    let mut m = connected(&[("working", "a")]);
    account_read(&mut m, signed_in_with(&["shop"]));

    let out = m.update(Msg::Tick {
        now: T0 + Millis(POLL_EVERY_MS),
    });
    assert!(account_asked(&out).is_empty(), "not at every board poll");

    let out = m.update(Msg::Tick {
        now: T0 + Millis(ACCOUNT_READ_EVERY_MS),
    });
    let [g] = account_asked(&out)[..] else {
        panic!("the minute passed: read again, {out:?}");
    };
    // Still waiting: the next tick doesn't start a second read beside it.
    let out = m.update(Msg::Tick {
        now: T0 + Millis(2 * ACCOUNT_READ_EVERY_MS),
    });
    assert!(account_asked(&out).is_empty(), "one read at a time");

    m.update(Msg::AccountRead {
        generation: g,
        read: Ok(signed_in_with(&["shop", "made-on-the-web"])),
        failed: None,
    });
    assert_eq!(team_names(&m), ["shop", "made-on-the-web"]);
}

#[test]
fn signed_out_the_clock_doesnt_read_the_account() {
    let mut m = connected(&[("working", "a")]);
    account_read(&mut m, api::local::AccountAnswer::SignedOut);
    let out = m.update(Msg::Tick {
        now: T0 + Millis(ACCOUNT_READ_EVERY_MS),
    });
    assert!(account_asked(&out).is_empty(), "{out:?}");
}

/// The window coming forward reads the account, unless a read is already waiting.
#[test]
fn the_window_coming_forward_reads_the_account_once() {
    let mut m = AppModel::new(Offset(0));
    // The read at launch is still waiting: no second one beside it.
    let mut out = Vec::new();
    m.read_account(&mut out);
    let [launch] = account_asked(&out)[..] else {
        panic!("{out:?}");
    };
    let out = m.update(Msg::WindowActivated { now: T0 });
    assert!(account_asked(&out).is_empty(), "{out:?}");
    m.update(Msg::AccountRead {
        generation: launch,
        read: Ok(signed_in_with(&["shop"])),
        failed: None,
    });

    let out = m.update(Msg::WindowActivated { now: T0 });
    let [g] = account_asked(&out)[..] else {
        panic!("the window came forward: read again, {out:?}");
    };
    m.update(Msg::AccountRead {
        generation: g,
        read: Ok(signed_in_with(&["shop", "made-on-the-web"])),
        failed: None,
    });
    assert_eq!(team_names(&m), ["shop", "made-on-the-web"]);
}

/// A background read is overtaken by one the person asks for: its late answer is dropped.
#[test]
fn an_older_background_read_never_replaces_a_newer_read() {
    let mut m = connected(&[("working", "a")]);
    account_read(&mut m, signed_in_with(&["shop"]));
    let out = m.update(Msg::WindowActivated { now: T0 });
    let [background] = account_asked(&out)[..] else {
        panic!("{out:?}");
    };
    let out = m.update(Msg::Show {
        section: Section::Settings,
        now: T0,
    });
    let [asked] = account_asked(&out)[..] else {
        panic!("{out:?}");
    };
    m.update(Msg::AccountRead {
        generation: asked,
        read: Ok(signed_in_with(&["shop", "lab"])),
        failed: None,
    });
    m.update(Msg::AccountRead {
        generation: background,
        read: Ok(signed_in_with(&["shop"])),
        failed: None,
    });
    assert_eq!(team_names(&m), ["shop", "lab"]);
}

/// A background read that can't tell (the server didn't answer, the command couldn't run)
/// leaves the signed-in read in place: the window doesn't flash "not signed in" and lose its
/// teams on a blip. What it can tell (signed out elsewhere) is shown.
#[test]
fn a_background_read_that_cant_tell_keeps_the_teams() {
    let mut m = connected(&[("working", "a")]);
    account_read(&mut m, signed_in_with(&["shop"]));
    let footer = m.shell_props().footer;
    for read in [
        Ok(api::local::AccountAnswer::NoAnswer {
            server: "https://sync.example.com".into(),
            why: "timed out".into(),
        }),
        Err("the command didn't run".into()),
    ] {
        let out = m.update(Msg::WindowActivated { now: T0 });
        let [g] = account_asked(&out)[..] else {
            panic!("{out:?}");
        };
        m.update(Msg::AccountRead {
            generation: g,
            read,
            failed: None,
        });
        assert_eq!(team_names(&m), ["shop"]);
        assert_eq!(m.shell_props().footer, footer);
    }
    // Nothing is left waiting: the next activation reads again.
    let out = m.update(Msg::WindowActivated { now: T0 });
    let [g] = account_asked(&out)[..] else {
        panic!("{out:?}");
    };
    m.update(Msg::AccountRead {
        generation: g,
        read: Ok(api::local::AccountAnswer::SignedOut),
        failed: None,
    });
    assert!(m.account.signed_in().is_none());
}
