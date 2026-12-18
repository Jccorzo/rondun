//! The model and the effort picked for a provider's starts.

use super::*;
use rules::launch::{Choice, Effort};

fn pick(m: &mut AppModel, tool: Agent, model: Option<&str>, effort: Option<Effort>) {
    m.update(Msg::SetLaunchModel {
        tool,
        model: model.map(str::to_owned),
    });
    m.update(Msg::SetLaunchEffort { tool, effort });
}

fn selected(picks: &[crate::launch::LaunchPickProps]) -> Vec<&str> {
    picks
        .iter()
        .filter(|p| p.selected)
        .map(|p| p.label.as_str())
        .collect()
}

#[test]
fn each_provider_offers_what_it_can_be_started_with() {
    let mut m = connected(&[]);
    // Nothing picked: every list starts on the provider's own setting.
    let claude = m.launch_options(Agent::ClaudeCode).expect("Claude Code");
    let labels: Vec<&str> = claude.models.iter().map(|p| p.label.as_str()).collect();
    assert_eq!(labels, ["Default", "Fable", "Opus", "Sonnet", "Haiku"]);
    assert_eq!(selected(&claude.models), ["Default"]);
    assert_eq!(claude.efforts.len(), 6);
    assert_eq!(selected(&claude.efforts), ["Default"]);
    assert_eq!(
        claude.efforts[0].spoken,
        "Claude Code effort: Default, selected"
    );
    // Codex takes an effort, and has no list of models here: its names change too often.
    let codex = m.launch_options(Agent::Codex).expect("Codex");
    assert!(codex.models.is_empty());
    let efforts: Vec<&str> = codex.efforts.iter().map(|p| p.label.as_str()).collect();
    assert_eq!(efforts, ["Default", "Low", "Medium", "High", "Extra high"]);
    // The other two take neither from here.
    assert_eq!(m.launch_options(Agent::Antigravity), None);
    assert_eq!(m.launch_options(Agent::Cursor), None);

    pick(&mut m, Agent::ClaudeCode, Some("opus"), Some(Effort::High));
    let claude = m.launch_options(Agent::ClaudeCode).unwrap();
    assert_eq!(selected(&claude.models), ["Opus"]);
    assert_eq!(selected(&claude.efforts), ["High"]);
    assert_eq!(
        m.launch_words(Agent::ClaudeCode).as_deref(),
        Some("Opus, High")
    );
    // One provider's pick is not another's.
    assert!(m.launch_choice(Agent::Codex).is_default());

    // Back to the provider's own.
    pick(&mut m, Agent::ClaudeCode, None, None);
    assert!(m.launch_choices.is_empty());
    assert_eq!(m.launch_words(Agent::ClaudeCode), None);
}

#[test]
fn a_pick_the_provider_cant_take_changes_nothing() {
    let mut m = connected(&[]);
    pick(&mut m, Agent::Antigravity, Some("opus"), Some(Effort::Low));
    pick(&mut m, Agent::Cursor, Some("grok"), None);
    // Codex has no "max".
    pick(&mut m, Agent::Codex, None, Some(Effort::Max));
    // Never a flag in a model's place.
    pick(
        &mut m,
        Agent::ClaudeCode,
        Some("--dangerously-skip-permissions"),
        None,
    );
    assert!(m.launch_choices.is_empty());
    // A refused pick leaves the one before it.
    pick(&mut m, Agent::Codex, None, Some(Effort::High));
    pick(&mut m, Agent::Codex, None, Some(Effort::Max));
    assert_eq!(
        m.launch_choice(Agent::Codex),
        Choice {
            model: None,
            effort: Some(Effort::High)
        }
    );
    // An action with a word no list has is no message at all.
    let none = crate::props::Action::SetLaunchEffort {
        tool: "claude-code".into(),
        effort: Some("most".into()),
    };
    assert!(none.msg(T0, || "id".into()).is_none());
}

#[test]
fn continue_sends_the_model_and_the_effort_picked_for_its_provider() {
    let mut m = connected(&[("stopped", "sess-1")]);
    pick(&mut m, Agent::Codex, Some("gpt-5.5"), Some(Effort::Xhigh));
    pick(&mut m, Agent::ClaudeCode, Some("opus"), None);
    m.update(Msg::OpenWorkHandover {
        session: SessionId::new("sess-1"),
    });
    m.update(Msg::PickTool(Agent::Codex));
    let Screen::Work(w) = &m.screen else {
        panic!("Work")
    };
    // The panel shows the picked provider's picks.
    let shown = m.work_props(w, T0).cont.options.expect("Codex's picks");
    assert_eq!(shown.tool, "codex");
    assert_eq!(selected(&shown.efforts), ["Extra high"]);
    let out = m.update(Msg::StartLocalContinue { now: T0 });
    let body = ask_for(&out, "/local/continue/start").body.expect("a body");
    assert_eq!(body["with"], "codex");
    assert_eq!(body["model"], "gpt-5.5");
    assert_eq!(body["effort"], "xhigh");
}

#[test]
fn continue_with_nothing_picked_sends_neither() {
    let mut m = connected(&[("stopped", "sess-1")]);
    // Another provider's pick is not sent.
    pick(&mut m, Agent::ClaudeCode, Some("opus"), Some(Effort::High));
    m.update(Msg::OpenWorkHandover {
        session: SessionId::new("sess-1"),
    });
    m.update(Msg::PickTool(Agent::Antigravity));
    let Screen::Work(w) = &m.screen else {
        panic!("Work")
    };
    assert_eq!(m.work_props(w, T0).cont.options, None);
    let out = m.update(Msg::StartLocalContinue { now: T0 });
    let body = ask_for(&out, "/local/continue/start").body.expect("a body");
    let fields = body.as_object().unwrap();
    assert!(!fields.contains_key("model") && !fields.contains_key("effort"));
}

#[test]
fn a_plans_start_command_carries_the_pick_before_the_prompt() {
    use crate::work::plan_start_command_for;
    let m = {
        let mut m = connected(&[]);
        pick(
            &mut m,
            Agent::ClaudeCode,
            Some("sonnet[1m]"),
            Some(Effort::Max),
        );
        pick(&mut m, Agent::Codex, None, Some(Effort::Low));
        m
    };
    let claude = plan_start_command_for(
        Agent::ClaudeCode,
        "/w",
        "/w/p.md",
        true,
        &m.launch_args(Agent::ClaudeCode),
    )
    .unwrap();
    assert!(
        claude.starts_with("claude --model 'sonnet[1m]' --effort max 'Read and implement"),
        "{claude}"
    );
    let codex = plan_start_command_for(
        Agent::Codex,
        "/w",
        "/w/p.md",
        true,
        &m.launch_args(Agent::Codex),
    )
    .unwrap();
    assert!(
        codex.starts_with(
            "codex --cd /w --sandbox workspace-write --config 'model_reasoning_effort=\"low\"' 'Read"
        ),
        "{codex}"
    );
    // Nothing picked: the command is as it was.
    let plain = plan_start_command_for(Agent::ClaudeCode, "/w", "/w/p.md", true, &[]).unwrap();
    assert!(plain.starts_with("claude 'Read and implement"), "{plain}");
}

#[test]
fn start_on_a_plans_row_says_what_is_picked_for_its_provider() {
    let mut m = connected(&[]);
    let out = m.update(Msg::Show {
        section: Section::Plans,
        now: T0,
    });
    answer(
        &mut m,
        &ask_for(&out, "/local/plans"),
        serde_json::json!({"server_time": T0.0, "plans": [{
            "project": {"id": "p1", "name": "shop"},
            "file": "f1",
            "path": "plans/q3.md",
            "title": "Q3 rollout",
            "visibility": "team",
            "summary": {
                "done": 0, "in_progress": 0, "pending": 6, "dropped": 0, "current_step": null
            },
            "session": null,
            "agents": [],
            "changed_at": T0.0
        }]}),
    );
    let tool = m.default_plan_provider();
    assert_eq!(tool, Agent::ClaudeCode);
    let spoken = |m: &AppModel| m.plans_props(T0).groups[0].rows[0].start_spoken.clone();
    assert_eq!(
        spoken(&m).as_deref(),
        Some("Start Q3 rollout with Claude Code")
    );
    pick(&mut m, tool, Some("opus"), Some(Effort::High));
    assert_eq!(
        spoken(&m).as_deref(),
        Some("Start Q3 rollout with Claude Code (Opus, High)")
    );
    // The row's Start runs that pick.
    let row = m.plans_props(T0).groups[0].rows[0].clone();
    let start = crate::props::Action::StartPlanWithProvider {
        project: row.project_id,
        file_path: row.path,
        provider: row.start_with.expect("Start"),
    };
    assert!(matches!(
        start.msg(T0, || "id".into()),
        Some(Msg::StartPlanWithProvider {
            provider: Agent::ClaudeCode,
            ..
        })
    ));
}
