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

fn typed(m: &mut AppModel, tool: Agent, text: &str) {
    m.update(Msg::TypeLaunchModel {
        tool,
        text: text.to_owned(),
    });
}

fn labels(picks: &[crate::launch::LaunchPickProps]) -> Vec<&str> {
    picks.iter().map(|p| p.label.as_str()).collect()
}

#[test]
fn each_provider_offers_what_it_can_be_started_with() {
    let mut m = connected(&[]);
    // Nothing picked: every list starts on the provider's own setting.
    let claude = m.launch_options(Agent::ClaudeCode);
    assert_eq!(
        labels(&claude.models),
        ["Default", "Fable", "Opus", "Sonnet", "Haiku"]
    );
    assert_eq!(selected(&claude.models), ["Default"]);
    assert_eq!(claude.model_field.placeholder, "Another model's name");
    assert_eq!(claude.efforts.len(), 6);
    assert_eq!(selected(&claude.efforts), ["Default"]);
    assert_eq!(
        claude.efforts[0].spoken,
        "Claude Code effort: Default, selected"
    );
    // The other three have no lasting list of models: the name is typed.
    let codex = m.launch_options(Agent::Codex);
    assert_eq!(labels(&codex.models), ["Default"]);
    assert_eq!(codex.model_field.placeholder, "A model's name");
    assert_eq!(
        labels(&codex.efforts),
        ["Default", "Low", "Medium", "High", "Extra high"]
    );
    let agy = m.launch_options(Agent::Antigravity);
    assert_eq!(labels(&agy.models), ["Default"]);
    assert_eq!(agy.model_field.placeholder, "A name from agy models");
    assert_eq!(agy.model_field.spoken, "Antigravity model's name");
    assert_eq!(
        labels(&agy.efforts),
        [
            "Default",
            "None",
            "Low",
            "Medium",
            "High",
            "Extra high",
            "Max"
        ]
    );
    let grok = m.launch_options(Agent::Cursor);
    assert_eq!(grok.model_field.placeholder, "A name from grok models");
    assert_eq!(
        labels(&grok.efforts),
        [
            "Default",
            "None",
            "Minimal",
            "Low",
            "Medium",
            "High",
            "Extra high",
            "Max"
        ]
    );

    pick(&mut m, Agent::ClaudeCode, Some("opus"), Some(Effort::High));
    let claude = m.launch_options(Agent::ClaudeCode);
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
fn a_typed_name_is_the_model_while_it_can_be_sent() {
    let mut m = connected(&[]);
    // Antigravity names its models as people read them.
    typed(&mut m, Agent::Antigravity, "Orchestrator (Neon)");
    m.update(Msg::SetLaunchEffort {
        tool: Agent::Antigravity,
        effort: Some(Effort::High),
    });
    assert_eq!(
        m.launch_args(Agent::Antigravity),
        ["--model", "Orchestrator (Neon)", "--effort", "high"]
    );
    let agy = m.launch_options(Agent::Antigravity);
    assert_eq!(agy.model_field.text, "Orchestrator (Neon)");
    assert_eq!(agy.model_field.error, None);
    // No pick of the list is the model: the typed name is.
    assert!(selected(&agy.models).is_empty());
    assert_eq!(
        m.launch_words(Agent::Antigravity).as_deref(),
        Some("Orchestrator (Neon), High")
    );

    // A space at the end, while the next word is typed, is not part of the name.
    typed(&mut m, Agent::Antigravity, "Orchestrator ");
    assert_eq!(
        m.launch_choice(Agent::Antigravity).model.as_deref(),
        Some("Orchestrator")
    );
    assert_eq!(
        m.launch_options(Agent::Antigravity).model_field.text,
        "Orchestrator "
    );

    // A name that can't be sent is shown with the reason, and the provider's own model is
    // used. The effort stays.
    typed(&mut m, Agent::Antigravity, "--dangerously-skip-permissions");
    let agy = m.launch_options(Agent::Antigravity);
    assert_eq!(agy.model_field.text, "--dangerously-skip-permissions");
    assert!(
        agy.model_field
            .error
            .as_deref()
            .is_some_and(|e| e.starts_with("A model's name is")),
        "{:?}",
        agy.model_field.error
    );
    assert_eq!(selected(&agy.models), ["Default"]);
    assert_eq!(m.launch_args(Agent::Antigravity), ["--effort", "high"]);

    // An emptied field is the provider's own model.
    typed(&mut m, Agent::Cursor, "grok-4.6");
    assert_eq!(m.launch_args(Agent::Cursor), ["--model", "grok-4.6"]);
    typed(&mut m, Agent::Cursor, "");
    assert!(m.launch_choice(Agent::Cursor).is_default());
    assert!(!m.launch_model_typed.contains_key(&Agent::Cursor));
}

#[test]
fn a_pick_of_the_list_empties_the_field_and_the_field_reporting_back_keeps_the_pick() {
    let mut m = connected(&[]);
    typed(&mut m, Agent::ClaudeCode, "claude-opus-4-7");
    assert_eq!(
        m.launch_args(Agent::ClaudeCode),
        ["--model", "claude-opus-4-7"]
    );
    // A typed name the list has selects its pick too.
    typed(&mut m, Agent::ClaudeCode, "opus");
    assert_eq!(
        selected(&m.launch_options(Agent::ClaudeCode).models),
        ["Opus"]
    );

    m.update(Msg::SetLaunchModel {
        tool: Agent::ClaudeCode,
        model: Some("sonnet".into()),
    });
    let claude = m.launch_options(Agent::ClaudeCode);
    assert_eq!(claude.model_field.text, "");
    assert_eq!(selected(&claude.models), ["Sonnet"]);
    // The emptied field says so: the pick stays.
    typed(&mut m, Agent::ClaudeCode, "");
    assert_eq!(
        m.launch_choice(Agent::ClaudeCode).model.as_deref(),
        Some("sonnet")
    );
}

#[test]
fn a_pick_the_provider_cant_take_changes_nothing() {
    let mut m = connected(&[]);
    // Antigravity has no "minimal", Codex no "max".
    pick(&mut m, Agent::Antigravity, None, Some(Effort::Minimal));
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
    let shown = m.work_props(w, T0).cont.options.expect("its picks");
    assert_eq!(shown.tool, "antigravity");
    assert_eq!(selected(&shown.models), ["Default"]);
    assert_eq!(selected(&shown.efforts), ["Default"]);
    let out = m.update(Msg::StartLocalContinue { now: T0 });
    let body = ask_for(&out, "/local/continue/start").body.expect("a body");
    let fields = body.as_object().unwrap();
    assert!(!fields.contains_key("model") && !fields.contains_key("effort"));
}

#[test]
fn a_plans_start_command_carries_the_pick_before_the_prompt() {
    use crate::work::{PlanWork, plan_start_command_for};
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
        PlanWork::Steps,
        false,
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
        PlanWork::Steps,
        false,
        &m.launch_args(Agent::Codex),
    )
    .unwrap();
    assert!(
        codex.starts_with(
            "codex --cd /w --sandbox workspace-write --config 'model_reasoning_effort=\"low\"' 'Read"
        ),
        "{codex}"
    );
    // Grok Build takes both as flags of its own.
    let grok = plan_start_command_for(
        Agent::Cursor,
        "/w",
        "/w/p.md",
        PlanWork::Steps,
        false,
        &[
            "--model".into(),
            "grok-4.6".into(),
            "--effort".into(),
            "high".into(),
        ],
    )
    .unwrap();
    assert!(
        grok.contains(" grok --model grok-4.6 --effort high 'Read and implement"),
        "{grok}"
    );
    // Antigravity's app can't be told a model: a pick starts its command in the terminal,
    // with the pick before the flag that carries the prompt.
    assert_eq!(
        plan_start_command_for(
            Agent::Antigravity,
            "/w",
            "/w/p.md",
            PlanWork::Steps,
            false,
            &[]
        ),
        None
    );
    let agy = plan_start_command_for(
        Agent::Antigravity,
        "/w",
        "/w/p.md",
        PlanWork::Steps,
        false,
        &[
            "--model".into(),
            "Orchestrator (Neon)".into(),
            "--effort".into(),
            "high".into(),
        ],
    )
    .unwrap();
    assert!(
        agy.starts_with(
            "agy --model 'Orchestrator (Neon)' --effort high --prompt-interactive 'Read and implement"
        ),
        "{agy}"
    );
    // Nothing picked: the command is as it was.
    let plain = plan_start_command_for(
        Agent::ClaudeCode,
        "/w",
        "/w/p.md",
        PlanWork::Steps,
        false,
        &[],
    )
    .unwrap();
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
    let start = |m: &AppModel| {
        let row = m.plans_props(T0).groups[0].rows[0].clone();
        row.button.expect("Start")
    };
    assert_eq!(start(&m).spoken, "Start Q3 rollout with Claude Code");
    pick(&mut m, tool, Some("opus"), Some(Effort::High));
    assert_eq!(
        start(&m).spoken,
        "Start Q3 rollout with Claude Code (Opus, High)"
    );
    // The row's Start runs that pick.
    assert!(matches!(
        start(&m).action.msg(T0, || "id".into()),
        Some(Msg::StartPlanWithProvider {
            provider: Agent::ClaudeCode,
            ..
        })
    ));
}

#[test]
fn provider_lists_keep_their_own_selection_and_launch_by_id() {
    let mut m = AppModel::new(Offset(0));
    for tool in [Agent::Codex, Agent::Antigravity, Agent::Cursor] {
        let out = m.update(Msg::ReadLaunchModels(tool));
        let [Out::ReadLaunchModels { generation, .. }] = out.as_slice() else {
            panic!("one lookup")
        };
        assert!(m.update(Msg::ReadLaunchModels(tool)).is_empty());
        assert!(m.launch_options(tool).loading);
        let id = format!("{}-model", tool.as_str());
        m.update(Msg::LaunchModelsRead {
            tool,
            generation: *generation,
            result: Ok(vec![(id.clone(), "Fast".into())]),
        });
        let opts = m.launch_options(tool);
        assert_eq!(labels(&opts.models), ["Default", "Fast"]);
        assert_eq!(selected(&opts.models), ["Default"]);
        pick(&mut m, tool, Some(&id), None);
        assert_eq!(m.launch_args(tool), ["--model", &id]);
        assert_eq!(m.launch_words(tool).as_deref(), Some("Fast"));
        assert_eq!(selected(&m.launch_options(tool).models), ["Fast"]);
        let out = m.update(Msg::ReadLaunchModels(tool));
        let [Out::ReadLaunchModels { generation, .. }] = out.as_slice() else {
            panic!("refresh")
        };
        m.update(Msg::LaunchModelsRead {
            tool,
            generation: *generation,
            result: Err(Failure::lost()),
        });
        assert!(m.launch_options(tool).load_error.is_some());
        assert_eq!(selected(&m.launch_options(tool).models), ["Fast"]);
    }
    assert!(
        m.update(Msg::ReadLaunchModels(Agent::ClaudeCode))
            .is_empty()
    );
}
