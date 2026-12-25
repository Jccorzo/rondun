//! The core reads the same things in every round, and the desktop app every few seconds. Preparing
//! a statement costs more than most of these reads, so the connection keeps the statement.

use crate::sessions::{SessionRow, tests::event};
use crate::test_support::{T0, store};
use crate::{LinkSaid, Store};
use rules::Millis;
use rules::actions::Surface;
use rules::session::{Agent, HookEvent, PauseReason};
use rules::session_link::LinkState;
use rusqlite::StatementStatus;
use rusqlite::trace::{TraceEvent, TraceEventCodes};
use std::sync::{Arc, Mutex};

/// What `f` runs with a statement that is prepared for this one time, by its text.
fn prepared_for(s: &mut Store, f: impl FnOnce(&mut Store)) -> Vec<String> {
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let all = seen.clone();
    let trace = move |event: TraceEvent<'_>| {
        // It is told before the run is counted.
        if let TraceEvent::Stmt(stmt, _) = event
            && (stmt.get_status(StatementStatus::Run) == 0
                || stmt.get_status(StatementStatus::RePrepare) > 0)
        {
            let sql = stmt.sql().split_whitespace().collect::<Vec<_>>().join(" ");
            all.lock().unwrap().push(sql);
        }
    };
    let what = TraceEventCodes::SQLITE_TRACE_STMT;
    s.conn.trace_v2(what, Some(trace)).unwrap();
    f(s);
    s.conn.trace_v2(what, None::<fn(TraceEvent<'_>)>).unwrap();
    let mut seen = std::mem::take(&mut *seen.lock().unwrap());
    // rusqlite starts and ends a transaction with a text of its own.
    seen.retain(|sql| !sql.starts_with("BEGIN") && sql != "COMMIT");
    seen
}

fn at(minute: i64) -> Millis {
    T0 + Millis(minute * Millis::MINUTE.0)
}

/// Two conversations of one repository with a project: the first stopped at a limit, the second
/// went on with its work.
fn two_sessions(s: &mut Store) -> [SessionRow; 2] {
    let mut apply = |id: &str, agent: Agent, kind: HookEvent, minute: i64| {
        let mut e = event(kind, minute * Millis::MINUTE.0);
        (e.external_id, e.agent) = (id.into(), api::Word(agent));
        e.folder = Some("/work/app".into());
        e.prompt = (kind == HookEvent::Prompt).then(|| "Go on".into());
        e.paths = match kind {
            HookEvent::AfterTools => vec!["src/a.rs".into()],
            _ => vec![],
        };
        e.reason = (kind == HookEvent::TurnFailed).then_some(api::Word(PauseReason::RateLimit));
        s.apply_event(&e, at(minute)).unwrap().session.unwrap()
    };
    apply("old", Agent::ClaudeCode, HookEvent::Prompt, 1);
    apply("old", Agent::ClaudeCode, HookEvent::AfterTools, 2);
    let old = apply("old", Agent::ClaudeCode, HookEvent::TurnFailed, 3);
    apply("new", Agent::Codex, HookEvent::Prompt, 10);
    let new = apply("new", Agent::Codex, HookEvent::AfterTools, 11);
    s.ensure_project(&old.repository_id, &|_| false, "p-1", at(11))
        .unwrap();
    let said = LinkSaid {
        from: &old.id,
        to: &new.id,
        stopped_at: old.worked_at,
        back_at: None,
        state: LinkState::Linked,
        plan: None,
        first_plan: None,
    };
    s.decide_link(&said, at(12)).unwrap();
    [old, new]
}

/// What one round of the core reads, for each repository, each project and each saved session.
fn round(s: &mut Store, sessions: &[SessionRow; 2], now: Millis) {
    let repository = sessions[0].repository_id.as_str();
    s.repositories(now).unwrap();
    s.repositories_to_place(now).unwrap();
    s.team_repositories(now).unwrap();
    s.pending_moves(now).unwrap();
    s.pending(repository, 200, now).unwrap();
    s.feed_position(repository, now).unwrap();
    s.deliveries_due(repository, now).unwrap();
    s.sent_to_read(repository, now).unwrap();
    s.follow_sent(repository, &[], now).unwrap();
    for x in sessions {
        s.session(&x.id, now).unwrap();
        s.left_behind(&x.id, now).unwrap();
        s.loop_watch(&x.id, now).unwrap();
    }
    for p in s.projects().unwrap() {
        s.project(&p.id).unwrap();
        s.project_repositories(&p.id).unwrap();
        s.now_in(&p.id).unwrap();
        s.is_left_empty(&p.id).unwrap();
        s.joined_folders(&p.id).unwrap();
        s.set_project_bucket(&p.id, false).unwrap();
        s.set_project_times(&p.id, Some(now), None).unwrap();
        s.set_project_times(&p.id, None, Some(now)).unwrap();
    }
}

/// What the app asks every five seconds.
fn answers(s: &mut Store, sessions: &[SessionRow; 2], now: Millis) {
    let repository = sessions[0].repository_id.as_str();
    s.board(repository, Surface::App, now).unwrap();
    s.team_copy(repository, now).unwrap();
    s.move_refusal(repository, now).unwrap();
    s.moving_to(repository, now).unwrap();
    s.join_refusal(repository, now).unwrap();
    s.checkouts(repository, now).unwrap();
    s.project_of(repository).unwrap();
    s.project_link(repository, now).unwrap();
    s.shortcuts(repository).unwrap();
    s.open_sessions(repository, now).unwrap();
    s.open_stops(now).unwrap();
    s.session_links(now).unwrap();
    s.takeovers_accepted().unwrap();
    s.sessions_with_edits().unwrap();
    s.team_name("t-1").unwrap();
    for x in sessions {
        s.session(&x.id, now).unwrap();
        s.newest_session(&x.id, now).unwrap();
        s.earlier_sessions(x, now).unwrap();
        s.takeover_of_session(&x.id, now).unwrap();
        s.linked_plans(&x.id).unwrap();
        s.dismissed_links(x).unwrap();
        s.worked_after(x, now, now).unwrap();
        s.work_after(&sessions[0], x, now).unwrap();
        s.session_folder(x).unwrap();
        s.session_access(&x.id).unwrap();
        s.prompts_with_times(&x.id, now).unwrap();
        s.touched(&x.id, now).unwrap();
        s.held_claim(&x.id, now).unwrap();
        s.item_held_between(&x.id, T0, now).unwrap();
    }
}

#[test]
fn what_is_read_again_and_again_keeps_its_statements() {
    let mut s = store();
    let sessions = two_sessions(&mut s);
    let both = |s: &mut Store| {
        round(s, &sessions, at(13));
        answers(s, &sessions, at(13));
    };
    let first = prepared_for(&mut s, both);
    assert!(
        first.len() > 50,
        "the first time each is prepared: {first:#?}"
    );
    let again = prepared_for(&mut s, both);
    assert!(
        again.is_empty(),
        "{} prepared again: {again:#?}",
        again.len()
    );
}
