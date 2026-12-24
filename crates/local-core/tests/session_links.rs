//! Links between sessions on the local socket: what rondun asks after work stopped in one tool,
//! what a person's answer changes, and what the plan shows after it.

use api::Word;
use api::local::{LinkChoices, LocalPlanView, LocalPlans, LocalSessionsSummary, SessionLinks};
use local_core::local::ApiCall;
use local_core::local_routes::LocalRoutes;
use local_core::stored::StoreLocal;
use rules::Millis;
use rules::actions::Surface;
use rules::session::{Agent, HookEvent, PauseReason};
use rules::session_link::LinkReason;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use store::Store;

const T0: i64 = 1_800_000_000_000;
const MIN: i64 = 60_000;
const PLAN: &str = "personal/plans/login.md";

/// One machine with a repository, its project and a plan in it. `now` is the machine's clock.
struct Place {
    root: PathBuf,
    folders: platform::Folders,
    local: Arc<StoreLocal>,
    routes: LocalRoutes,
    project: String,
    repository: String,
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

thread_local! {
    static NOW: AtomicI64 = const { AtomicI64::new(T0) };
}

fn now() -> Millis {
    Millis(NOW.with(|n| n.load(Ordering::Relaxed)))
}

fn at(minute: i64) -> Millis {
    Millis(T0 + minute * MIN)
}

impl Place {
    fn new() -> Place {
        let root = std::env::temp_dir().join(format!("rondun-links-{}", testkit::server::new_id()));
        for checkout in ["shop", "shop-2"] {
            std::fs::create_dir_all(root.join(checkout)).unwrap();
        }
        let vars = platform::Vars {
            rondun_home: Some(root.join("home")),
            user_id: Some("test".into()),
            ..platform::Vars::default()
        };
        let folders = platform::Folders::resolve(platform::Os::current(), &vars).unwrap();
        std::fs::create_dir_all(folders.data()).unwrap();
        let store = Store::open(&folders.data().join(store::FILE_NAME)).unwrap();
        let local = Arc::new(StoreLocal::new(store, now));
        local.keep_files_in(folders.clone());
        let mut p = Place {
            routes: LocalRoutes {
                setup: Err("no settings files in this test".into()),
                facts: local.clone(),
                now,
            },
            local,
            folders,
            root,
            project: String::new(),
            repository: String::new(),
        };
        let first = p.does(Agent::ClaudeCode, "first", HookEvent::Start, -10, |_| {});
        let project = p
            .local
            .with(|s, now| {
                local_core::files::project_of_repository(s, &p.folders, &first.repository_id, now)
            })
            .unwrap();
        (p.project, p.repository) = (project.id, first.repository_id);
        p.writes_file(
            "first",
            PLAN,
            "# Login\n\n- [x] Build the form\n- [ ] Add tests\n",
        );
        // The machine's clock is right after its first session: it is no part of the story.
        p.does(Agent::ClaudeCode, "first", HookEvent::End, -9, |_| {});
        p
    }

    /// One event of a conversation, `minute` minutes after the story's start.
    fn does(
        &self,
        agent: Agent,
        id: &str,
        event: HookEvent,
        minute: i64,
        edit: impl FnOnce(&mut store::Event),
    ) -> store::SessionRow {
        NOW.with(|n| n.store(at(minute).0, Ordering::Relaxed));
        let mut e = store::Event {
            root_key: "path:/work/shop".into(),
            repository_name: "shop".into(),
            agent: Word(agent),
            external_id: id.into(),
            parent_id: None,
            event: Word(event),
            reason: None,
            attended: None,
            at: at(minute).0,
            seq: at(minute).0,
            paths: vec![],
            tool_digests: vec![],
            title: None,
            repeat_key: None,
            ran_shell: false,
            carries_context: true,
            takes_waiting: true,
            transcript_path: None,
            tool: None,
            prompt: None,
            folder: Some(self.root.join("shop").to_string_lossy().into_owned()),
            limit_resets_at: None,
        };
        edit(&mut e);
        self.local
            .with(|s, now| s.apply_event(&e, now))
            .unwrap()
            .session
            .expect("a session")
    }

    fn says(&self, agent: Agent, id: &str, text: &str, minute: i64) -> store::SessionRow {
        self.does(agent, id, HookEvent::Prompt, minute, |e| {
            e.prompt = Some(text.into());
            e.title = Some(text.lines().next().unwrap_or_default().into());
        })
    }

    fn edits(&self, agent: Agent, id: &str, path: &str, minute: i64) -> store::SessionRow {
        self.does(agent, id, HookEvent::AfterTools, minute, |e| {
            e.paths = vec![path.into()];
        })
    }

    fn hits_limit(&self, agent: Agent, id: &str, minute: i64) -> store::SessionRow {
        self.does(agent, id, HookEvent::TurnFailed, minute, |e| {
            e.reason = Some(Word(PauseReason::RateLimit));
            e.limit_resets_at = Some(at(minute + 180).0);
        })
    }

    /// A new conversation takes over the work of one that stopped, as `rondun continue` does it.
    fn continues(
        &self,
        old: &store::SessionRow,
        agent: Agent,
        id: &str,
        minute: i64,
    ) -> store::SessionRow {
        let new = self.does(agent, id, HookEvent::Start, minute, |_| {});
        self.local.with(|s, now| {
            let item = s.held_claim(&old.id, now).unwrap().unwrap().item_id;
            let limit = rules::takeover::TakeoverReason::Limit;
            let offer = s.offer_takeover(&item, &old.id, limit, now).unwrap();
            s.accept_takeover(&offer.id, &new.id, None, now).unwrap();
        });
        new
    }

    fn id(&self, conversation: &str) -> String {
        let repository = self.repository.clone();
        let open = self.local.with(|s, now| s.open_sessions(&repository, now));
        open.unwrap()
            .into_iter()
            .find(|s| s.external_id == conversation)
            .expect("an open session")
            .id
    }

    fn writes_file(&self, conversation: &str, path: &str, text: &str) {
        let session = self.id(conversation);
        self.local.with(|s, now| {
            let seen = s
                .file_at(&self.project, path)
                .unwrap()
                .and_then(|f| f.disk_sha256);
            local_core::files::write_text(
                s,
                &self.folders,
                &self.project,
                path,
                text,
                seen.as_deref(),
                rules::project_file::VersionSource::Tool,
                Some(&session),
                now,
            )
            .unwrap();
        });
    }

    /// Claude Code works on the plan and hits its limit at minute 2.
    fn claude_stops_on_the_plan(&self) -> store::SessionRow {
        self.says(Agent::ClaudeCode, "claude", &format!("Build {PLAN}"), 0);
        self.edits(Agent::ClaudeCode, "claude", "src/login.rs", 1);
        self.hits_limit(Agent::ClaudeCode, "claude", 2)
    }

    fn ask_as(
        &self,
        surface: Surface,
        name: &str,
        params: &[&str],
        body: Option<Value>,
    ) -> (u16, Value) {
        let r = api::routes::route(name).unwrap();
        let path = api::routes::fill(r.path, params);
        let a = self
            .routes
            .answer(&ApiCall {
                method: r.method,
                path: &path,
                body: body.as_ref(),
                surface,
            })
            .expect("a local route");
        (a.status, a.body)
    }

    fn read<T: serde::de::DeserializeOwned>(&self, name: &str, params: &[&str]) -> T {
        let (status, body) = self.ask_as(Surface::App, name, params, None);
        assert_eq!(status, 200, "{body}");
        serde_json::from_value(body).unwrap()
    }

    fn links(&self) -> SessionLinks {
        let summary: LocalSessionsSummary = self.read("local_sessions_summary", &[]);
        summary.links.expect("this core knows links")
    }

    /// `(from, to, reason)` of every suggestion, by conversation.
    fn asked(&self) -> Vec<(String, Agent, LinkReason)> {
        self.links()
            .suggestions
            .iter()
            .map(|s| {
                (
                    s.from.to_string(),
                    s.to.agent.known().unwrap(),
                    s.reason.known().unwrap(),
                )
            })
            .collect()
    }

    fn plan(&self) -> LocalPlanView {
        let plans: LocalPlans = self.read("local_plans", &[]);
        plans.plans.into_iter().find(|p| p.path == PLAN).unwrap()
    }

    fn shown_plan(&self, session: &str) -> Value {
        let (status, body) = self.ask_as(Surface::App, "local_session_plan", &[session], None);
        assert_eq!(status, 200, "{body}");
        body["file_path"].clone()
    }

    fn decide(&self, from: &store::SessionRow, to: &str, decision: &str) -> (u16, Value) {
        self.ask_as(
            Surface::App,
            "local_link_decide",
            &[],
            Some(json!({
                "from": from.id, "to": to, "stopped_at": from.worked_at.0, "decision": decision
            })),
        )
    }
}

#[test]
fn a_plan_that_goes_on_in_another_tool_is_asked_about_linked_and_shown_in_turns() {
    let p = Place::new();
    let claude = p.claude_stops_on_the_plan();
    assert!(p.asked().is_empty());

    // Codex is given the plan. Until it edits something it may only read it.
    p.says(Agent::Codex, "codex", &format!("Go on with {PLAN}"), 10);
    assert!(p.asked().is_empty());
    let codex = p.edits(Agent::Codex, "codex", "tests/login.rs", 12);
    let links = p.links();
    assert_eq!(links.suggestions.len(), 1);
    let ask = &links.suggestions[0];
    assert_eq!(ask.from.as_str(), claude.id);
    assert_eq!(ask.stopped_at, claude.worked_at.into());
    assert_eq!(ask.to.session.as_str(), codex.id);
    assert_eq!(ask.reason.known(), Some(LinkReason::SamePlan));
    assert_eq!(ask.at, at(10).into());
    // Asking changes nothing: the stop is still the person's.
    p.local
        .with(|s, now| assert_eq!(s.open_stops(now).unwrap().len(), 1));

    let (status, body) = p.decide(&claude, &codex.id, "linked");
    assert_eq!(status, 200, "{body}");
    let said: SessionLinks = serde_json::from_value(body).unwrap();
    assert!(said.suggestions.is_empty());
    assert_eq!(said.links.len(), 1);
    assert!(said.links[0].current);
    assert_eq!(said.links[0].stopped_at, claude.worked_at.into());
    assert_eq!(
        said.links[0].pause_reason.as_ref().and_then(|r| r.known()),
        Some(PauseReason::RateLimit)
    );
    assert_eq!(said.links[0].limit_resets_at, Some(at(182).into()));
    assert_eq!(p.links(), said);
    p.local
        .with(|s, now| assert!(s.open_stops(now).unwrap().is_empty()));

    let plan = p.plan();
    let turns = |plan: &LocalPlanView| -> Vec<(Agent, i64)> {
        plan.turns
            .iter()
            .map(|t| (t.agent.known().unwrap(), (t.at.0 - T0) / MIN))
            .collect()
    };
    // The conversation that wrote the plan comes first.
    assert_eq!(
        turns(&plan),
        [
            (Agent::ClaudeCode, -10),
            (Agent::ClaudeCode, 0),
            (Agent::Codex, 1)
        ]
    );
    assert_eq!(plan.session.as_ref().unwrap().as_str(), codex.id);

    // Codex stops too, and the person goes back to Claude Code.
    p.hits_limit(Agent::Codex, "codex", 20);
    let codex = p.local.with(|s, now| s.session(&codex.id, now)).unwrap();
    p.says(Agent::ClaudeCode, "claude", "Go on", 200);
    assert_eq!(
        p.asked(),
        [(codex.id.clone(), Agent::ClaudeCode, LinkReason::Returned)]
    );
    let (status, body) = p.decide(&codex, &claude.id, "linked");
    assert_eq!(status, 200, "{body}");
    let plan = p.plan();
    assert_eq!(
        turns(&plan).iter().map(|t| t.0).collect::<Vec<_>>(),
        [
            Agent::ClaudeCode,
            Agent::ClaudeCode,
            Agent::Codex,
            Agent::ClaudeCode
        ]
    );
    assert_eq!(plan.session.as_ref().unwrap().as_str(), claude.id);
    assert_eq!(p.links().links.iter().filter(|l| l.current).count(), 1);
}

#[test]
fn a_review_an_agent_nobody_watches_and_work_in_another_checkout_are_not_asked_about() {
    let p = Place::new();
    p.claude_stops_on_the_plan();
    let ask = format!("Review {PLAN}");
    // rondun's own "ask another tool to review": it reads the plan and writes its review.
    p.says(Agent::Codex, "reviewer", &ask, 10);
    p.does(Agent::Codex, "reviewer", HookEvent::AfterTools, 11, |e| {
        e.paths = vec![".rondun/files/shop/reviews/2027-01-15-login.md".into()];
    });
    p.writes_file("reviewer", "reviews/2027-01-15-login.md", "# Review\n");
    // An agent another one runs, or one in a script.
    for (id, parent, attended) in [
        ("child", Some("reviewer"), None),
        ("script", None, Some(false)),
    ] {
        p.does(Agent::OpenCode, id, HookEvent::Prompt, 12, |e| {
            e.prompt = Some(ask.clone());
            e.parent_id = parent.map(Into::into);
            e.attended = attended;
        });
        p.edits(Agent::OpenCode, id, "src/login.rs", 13);
    }
    // The same files, and nothing that names the plan.
    p.says(Agent::Cursor, "other-work", "Fix the colours", 14);
    p.edits(Agent::Cursor, "other-work", "src/login.rs", 15);
    // The plan, in another checkout.
    let elsewhere = p.root.join("shop-2").to_string_lossy().into_owned();
    p.does(
        Agent::Antigravity,
        "elsewhere",
        HookEvent::Prompt,
        16,
        |e| {
            e.prompt = Some(ask.clone());
            e.folder = Some(elsewhere.clone());
        },
    );
    p.does(
        Agent::Antigravity,
        "elsewhere",
        HookEvent::AfterTools,
        17,
        |e| {
            e.paths = vec!["src/login.rs".into()];
            e.folder = Some(elsewhere.clone());
        },
    );
    assert_eq!(p.asked(), []);

    // The person may still say so: those they can choose, and no subagent.
    let choices: LinkChoices = p.read("local_session_links", &[&p.id("claude")]);
    let offered: Vec<_> = choices
        .went_on
        .iter()
        .map(|c| c.other.agent.known().unwrap())
        .collect();
    assert_eq!(
        offered,
        [
            Agent::Antigravity,
            Agent::Cursor,
            Agent::OpenCode,
            Agent::Codex
        ]
    );
    assert!(choices.went_on.iter().all(|c| c.reason.is_none()));
    assert_eq!(choices.went_on[0].folder.as_deref(), Some(&*elsewhere));
}

#[test]
fn a_tool_that_writes_the_plan_is_asked_about_and_a_dismissed_pair_is_not_asked_again() {
    let p = Place::new();
    let claude = p.claude_stops_on_the_plan();
    // OpenCode tells rondun no prompt: that it wrote the plan is the evidence.
    p.does(Agent::OpenCode, "open", HookEvent::Prompt, 10, |_| {});
    p.writes_file(
        "open",
        PLAN,
        "# Login\n\n- [x] Build the form\n- [x] Add tests\n",
    );
    let open = p.id("open");
    assert_eq!(
        p.asked(),
        [(claude.id.clone(), Agent::OpenCode, LinkReason::SamePlan)]
    );
    // A second one that fits: both are named, and the person chooses.
    p.says(Agent::Codex, "codex", &format!("Go on with {PLAN}"), 11);
    p.edits(Agent::Codex, "codex", "tests/login.rs", 12);
    assert_eq!(p.asked().len(), 2);

    let (status, body) = p.decide(&claude, &open, "dismissed");
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        p.asked(),
        [(claude.id.clone(), Agent::Codex, LinkReason::SamePlan)]
    );
    // They may still link it by hand, and take that back.
    assert_eq!(p.decide(&claude, &open, "linked").0, 200);
    assert!(p.asked().is_empty());
    assert_eq!(p.decide(&claude, &open, "dismissed").0, 200);
    assert_eq!(p.asked().len(), 1);
}

#[test]
fn more_work_on_the_plan_takes_no_question_away() {
    let p = Place::new();
    let claude = p.claude_stops_on_the_plan();
    let opens = |id: &str, access: &str, minute: i64| {
        NOW.with(|n| n.store(at(minute).0, Ordering::Relaxed));
        p.local.with(|s, now| {
            s.record_session_access(id, &p.project, PLAN, access, "MCP", now)
                .unwrap();
        });
    };
    // Codex opens the plan, works, and looks at it once more at the end.
    let codex = p.says(Agent::Codex, "codex", "Go on", 9);
    opens(&codex.id, "read", 10);
    p.edits(Agent::Codex, "codex", "tests/login.rs", 12);
    let asked = [(claude.id.clone(), Agent::Codex, LinkReason::SamePlan)];
    assert_eq!(p.asked(), asked);
    opens(&codex.id, "read", 13);
    assert_eq!(p.asked(), asked);
    // It ticks a step the same day, and another one two days later.
    opens(&codex.id, "write", 14);
    opens(&codex.id, "write", 2 * 24 * 60);
    assert_eq!(p.asked(), asked);
    assert_eq!(p.links().suggestions[0].at, at(14).into());
}

#[test]
fn a_conversation_opened_again_keeps_its_plan_and_its_place() {
    let p = Place::new();
    p.says(Agent::ClaudeCode, "claude", &format!("Build {PLAN}"), -5);
    p.edits(Agent::ClaudeCode, "claude", "src/login.rs", -4);
    p.does(Agent::ClaudeCode, "claude", HookEvent::End, -3, |_| {});
    // Opened again. Nothing in it names the plan.
    p.says(Agent::ClaudeCode, "claude", "Go on", -2);
    let claude = p.hits_limit(Agent::ClaudeCode, "claude", 0);
    p.says(Agent::Codex, "codex", &format!("Go on with {PLAN}"), 9);
    let codex = p.edits(Agent::Codex, "codex", "tests/login.rs", 10);
    let asked = [(claude.id.clone(), Agent::Codex, LinkReason::SamePlan)];
    assert_eq!(p.asked(), asked);
    assert_eq!(p.decide(&claude, &codex.id, "linked").0, 200);
    let tools = |p: &Place| -> Vec<Agent> {
        let turns = p.plan().turns;
        turns.iter().map(|t| t.agent.known().unwrap()).collect()
    };
    let three = [Agent::ClaudeCode, Agent::ClaudeCode, Agent::Codex];
    assert_eq!(tools(&p), three, "the first one wrote the plan");

    // The one it went on in is closed and opened again: the link and the plan show it there.
    p.does(Agent::Codex, "codex", HookEvent::End, 20, |_| {});
    let again = p.says(Agent::Codex, "codex", "Now the last step", 30);
    assert_ne!(again.id, codex.id);
    assert_eq!(p.links().links[0].to.session.as_str(), again.id);
    assert_eq!(p.plan().session.unwrap().as_str(), again.id);
    assert_eq!(tools(&p), three);
}

#[test]
fn a_plan_stays_where_it_was_when_its_conversation_goes_on_to_another_plan() {
    let other = "personal/plans/colours.md";
    let has_it = |p: &Place| p.plan().session.unwrap().as_str().to_owned();
    // Taken over, and the new one is closed and opened again for something else.
    let p = Place::new();
    let claude = p.claude_stops_on_the_plan();
    let codex = p.continues(&claude, Agent::Codex, "codex", 5);
    p.edits(Agent::Codex, "codex", "src/login.rs", 6);
    p.does(Agent::Codex, "codex", HookEvent::End, 7, |_| {});
    p.does(Agent::Codex, "codex", HookEvent::Start, 60, |_| {});
    p.writes_file("codex", other, "# Colours\n\n- [ ] Choose them\n");
    p.edits(Agent::Codex, "codex", "src/colours.rs", 61);
    assert_eq!(has_it(&p), codex.id);

    // Linked, and the first one goes on to something else, in the same session or a new one.
    for closes in [false, true] {
        let p = Place::new();
        let claude = p.claude_stops_on_the_plan();
        let codex = p.says(Agent::Codex, "codex", &format!("Go on with {PLAN}"), 9);
        assert_eq!(p.decide(&claude, &codex.id, "linked").0, 200);
        p.does(Agent::Codex, "codex", HookEvent::End, 20, |_| {});
        if closes {
            p.says(Agent::ClaudeCode, "claude", "Thanks", 30);
            p.does(Agent::ClaudeCode, "claude", HookEvent::TurnDone, 31, |_| {});
            p.does(Agent::ClaudeCode, "claude", HookEvent::End, 32, |_| {});
        }
        p.says(Agent::ClaudeCode, "claude", "Now the colours", 60);
        p.writes_file("claude", other, "# Colours\n\n- [ ] Choose them\n");
        assert_eq!(has_it(&p), codex.id, "closed: {closes}");
    }
}

impl Place {
    /// What a checkpoint saves of a session's plan.
    fn saves_plan(&self, session: &store::SessionRow, step: &str) -> Option<String> {
        let who = format!("Session {}, Claude Code.", session.handle);
        let text = format!("# Plan\n\n{who}\n\n## Plan (approved)\n\n- [ ] {step}\n");
        let plan = self.local.with(|s, now| {
            local_core::files::save_session_plan(s, &self.folders, &session.id, &text, now)
        });
        plan.unwrap().map(|p| p.file)
    }

    /// The person moves a file to a new project, "Docs".
    fn moves_to_docs(&self, file: &str) {
        let docs = self
            .local
            .with(|s, _| s.create_project("p-docs", "Docs", "docs"))
            .unwrap()
            .id;
        let (status, body) = self.ask_as(
            Surface::App,
            "local_project_file_move",
            &[&self.project, file],
            Some(json!({"target_project": docs})),
        );
        assert_eq!(status, 200, "{body}");
    }

    /// The first step of the plan a session shows.
    fn step(&self, session: &str) -> String {
        let (_, plan) = self.ask_as(Surface::App, "local_session_plan", &[session], None);
        plan["steps"][0]["text"].as_str().unwrap().to_owned()
    }
}

#[test]
fn a_conversation_opened_again_keeps_its_title_and_saves_its_plan_once() {
    let p = Place::new();
    p.says(Agent::ClaudeCode, "claude", "Fix the colours", 1);
    let first = p.does(Agent::ClaudeCode, "claude", HookEvent::TurnDone, 2, |_| {});
    let plan = p.saves_plan(&first, "Choose them").expect("a new plan");
    p.does(Agent::ClaudeCode, "claude", HookEvent::End, 3, |_| {});
    let codex = p.says(Agent::Codex, "codex", "Go on", 10);
    let again = p.does(Agent::ClaudeCode, "claude", HookEvent::Start, 20, |_| {});

    // It has no title of its own yet, and its transcript still holds the plan.
    let choices: LinkChoices = p.read("local_session_links", &[&codex.id]);
    let mut from = choices.came_from.iter();
    let claude = from.find(|c| c.other.session.as_str() == again.id).unwrap();
    assert_eq!(claude.other.title.as_deref(), Some("Fix the colours"));
    assert_eq!(p.saves_plan(&again, "Choose them"), None, "nothing new");
    assert_eq!(p.step(&again.id), "Choose them");
    // Another plan is another file.
    let other = p.saves_plan(&again, "Paint the door").expect("a new plan");
    assert_ne!(other, plan);
    assert_eq!(p.saves_plan(&again, "Paint the door"), None);
}

#[test]
fn a_new_plan_never_replaces_the_one_that_went_on_in_another_session() {
    for closes in [false, true] {
        let p = Place::new();
        let claude = p.says(Agent::ClaudeCode, "claude", "Fix the colours", 1);
        let plan = p.saves_plan(&claude, "Choose them").expect("a new plan");
        let mut claude = p.does(Agent::ClaudeCode, "claude", HookEvent::TurnDone, 2, |_| {});
        if closes {
            p.does(Agent::ClaudeCode, "claude", HookEvent::End, 3, |_| {});
        }
        let codex = p.says(Agent::Codex, "codex", "Go on", 10);
        assert_eq!(p.decide(&claude, &codex.id, "linked").0, 200);
        assert_eq!(p.step(&codex.id), "Choose them");

        claude = p.says(Agent::ClaudeCode, "claude", "Now the door", 20);
        let other = p.saves_plan(&claude, "Paint it").expect("a new plan");
        assert_ne!(other, plan, "closed: {closes}");
        assert_eq!(p.step(&codex.id), "Choose them");
        assert_eq!(p.step(&claude.id), "Paint it");
        // From here on that one is its plan, and changes in place.
        assert_eq!(p.saves_plan(&claude, "Paint it red"), Some(other));
    }
}

/// Why the next change of a session's plan goes into a new file.
#[derive(Clone, Copy, Debug, PartialEq)]
enum GoesOn {
    /// The work went on in a linked session, which has the plan.
    Linked,
    /// The person edited it.
    Edited,
    /// The tool closed the conversation and opened it again.
    OpenedAgain,
}

/// The plan was saved while its project was only on this machine, and waits for a person's yes to
/// go to the team. The new file its next change goes into is what rondun makes of it, so that one
/// waits too, and the same yes sends both.
#[test]
fn a_plan_that_waits_for_a_yes_waits_in_the_new_file_it_goes_on_in() {
    for why in [GoesOn::Linked, GoesOn::Edited, GoesOn::OpenedAgain] {
        let p = Place::new();
        let claude = p.says(Agent::ClaudeCode, "claude", "Fix the colours", 1);
        let plan = p.saves_plan(&claude, "Choose them").expect("a new plan");
        // The team has the project, and this machine is in the team again.
        let example = api::examples::all()
            .into_iter()
            .find(|e| e.name == "project.active");
        let mut view: api::requests::One<api::project::ProjectView> =
            serde_json::from_value(example.unwrap().json).unwrap();
        view.view.id = api::ProjectId::new(&p.project);
        let back = |s: &mut Store, _| s.back_in_team(&view.view);
        assert!(p.local.with(back).unwrap());
        let file = |id: &str| p.local.with(|s, _| s.file(id)).unwrap();
        let waits = Some(rules::project_file::HeldBack::NotShared);
        assert_eq!(file(&plan).held, waits);

        match why {
            GoesOn::Linked => {
                let codex = p.says(Agent::Codex, "codex", "Go on", 10);
                assert_eq!(p.decide(&claude, &codex.id, "linked").0, 200);
                assert_eq!(p.step(&codex.id), "Choose them");
            }
            GoesOn::Edited => {
                let folder = p.folders.projects().join("shop");
                std::fs::write(folder.join(file(&plan).path), "# Mine now\n").unwrap();
            }
            GoesOn::OpenedAgain => {
                p.does(Agent::ClaudeCode, "claude", HookEvent::End, 10, |_| {});
            }
        }
        let claude = p.says(Agent::ClaudeCode, "claude", "Now the door", 20);
        let other = p.saves_plan(&claude, "Paint it").expect("a new plan");
        assert_ne!(other, plan, "{why:?}");
        assert_eq!(file(&other).held, waits, "{why:?}");
        // Both, and the plan the story began with.
        let shares = |s: &mut Store, _| s.share_waiting(&p.project);
        assert_eq!(p.local.with(shares).unwrap(), 3, "{why:?}");
        assert_eq!((file(&plan).held, file(&other).held), (None, None));
    }
}

#[test]
fn a_conversation_is_asked_about_once_and_not_for_being_opened_again() {
    let p = Place::new();
    let claude = p.claude_stops_on_the_plan();
    p.says(Agent::Codex, "codex", &format!("Go on with {PLAN}"), 9);
    p.edits(Agent::Codex, "codex", "tests/login.rs", 10);
    p.does(Agent::Codex, "codex", HookEvent::TurnDone, 11, |_| {});
    p.does(Agent::Codex, "codex", HookEvent::End, 12, |_| {});
    let again = p.does(Agent::Codex, "codex", HookEvent::Start, 13, |_| {});
    let asked = [(claude.id.clone(), Agent::Codex, LinkReason::SamePlan)];
    assert_eq!(p.asked(), asked);
    assert_eq!(p.links().suggestions[0].to.session.as_str(), again.id);
    let choices: LinkChoices = p.read("local_session_links", &[&claude.id]);
    assert_eq!(choices.went_on.len(), 1);
    // Put away, it stays away when the other conversation is opened once more.
    assert_eq!(p.decide(&claude, &again.id, "dismissed").0, 200);
    p.does(Agent::Codex, "codex", HookEvent::End, 14, |_| {});
    p.does(Agent::Codex, "codex", HookEvent::Start, 15, |_| {});
    assert!(p.asked().is_empty());

    // Codex had finished its turn. Opened only to read it, it isn't asked where its work went,
    // not even about the conversation its work came from.
    let claude = p.says(Agent::ClaudeCode, "claude", "Go on here", 16);
    NOW.with(|n| n.store(at(60).0, Ordering::Relaxed));
    assert!(p.asked().iter().all(|(from, _, _)| *from == claude.id));
}

#[test]
fn a_plan_whose_work_moved_goes_to_the_next_session_that_works_on_it() {
    let p = Place::new();
    let claude = p.claude_stops_on_the_plan();
    let codex = p.says(Agent::Codex, "codex", &format!("Go on with {PLAN}"), 10);
    assert_eq!(p.decide(&claude, &codex.id, "linked").0, 200);
    p.does(Agent::Codex, "codex", HookEvent::End, 20, |_| {});
    let last = |p: &Place| p.plan().turns.last().unwrap().agent.known().unwrap();
    assert_eq!(p.plan().session.unwrap().as_str(), codex.id);

    // The next day another one starts on it. It has the plan at once, and a turn once it works.
    let day = 24 * 60;
    let open = p.says(Agent::Cursor, "next", &format!("Build {PLAN}"), day);
    assert_eq!(p.plan().session.unwrap().as_str(), open.id);
    assert_eq!(last(&p), Agent::Codex);
    p.edits(Agent::Cursor, "next", "tests/login.rs", day + 2);
    assert_eq!(p.plan().session.unwrap().as_str(), open.id);
    assert_eq!(last(&p), Agent::Cursor);
}

#[test]
fn a_takeover_moves_the_plan_both_worked_on_and_not_one_the_new_session_made() {
    let p = Place::new();
    let tools = |plan: &LocalPlanView| -> Vec<Agent> {
        let turns = plan.turns.iter();
        turns.map(|t| t.agent.known().unwrap()).collect()
    };
    let claude = p.claude_stops_on_the_plan();
    let codex = p.continues(&claude, Agent::Codex, "codex", 5);
    let plan = p.plan();
    assert_eq!(plan.session.as_ref().unwrap().as_str(), codex.id);
    assert_eq!(tools(&plan).last(), Some(&Agent::Codex));
    assert!(tools(&plan).contains(&Agent::ClaudeCode));

    // No plan at all, until the second one writes its own.
    p.edits(Agent::OpenCode, "no-plan", "src/colours.rs", 6);
    let old = p.hits_limit(Agent::OpenCode, "no-plan", 7);
    p.continues(&old, Agent::Cursor, "writer", 8);
    let own = "plans/colours.md";
    p.writes_file("writer", own, "# Colours\n\n- [ ] Choose them\n");
    let plans: LocalPlans = p.read("local_plans", &[]);
    let made = plans.plans.iter().find(|p| p.path == own).unwrap();
    assert!(tools(made).is_empty(), "nothing moved");
    let agents: Vec<_> = made.agents.iter().map(|a| a.known().unwrap()).collect();
    assert_eq!(agents, [Agent::Cursor]);
}

#[test]
fn a_question_is_not_kept_for_ever() {
    let p = Place::new();
    p.claude_stops_on_the_plan();
    p.says(Agent::Codex, "codex", &format!("Go on with {PLAN}"), 10);
    p.edits(Agent::Codex, "codex", "tests/login.rs", 12);
    let day = 24 * 60;
    NOW.with(|n| n.store(at(6 * day).0, Ordering::Relaxed));
    assert_eq!(p.asked().len(), 1);
    NOW.with(|n| n.store(at(7 * day + 10).0, Ordering::Relaxed));
    assert!(p.asked().is_empty());
}

#[test]
fn a_linked_session_shows_the_plan_until_the_link_is_removed() {
    let p = Place::new();
    let claude = p.claude_stops_on_the_plan();
    // Nothing says what Codex works on.
    let codex = p.says(Agent::Codex, "codex", "Go on where we were", 10);
    assert_eq!(p.shown_plan(&codex.id), Value::Null);
    assert!(p.asked().is_empty());
    assert_eq!(p.decide(&claude, &codex.id, "linked").0, 200);
    assert_eq!(p.shown_plan(&codex.id), PLAN);
    assert_eq!(p.plan().session.unwrap().as_str(), codex.id);

    // The plan moves to another project, and it is still theirs.
    p.moves_to_docs(p.plan().file.as_str());
    assert_eq!(p.shown_plan(&codex.id), PLAN);
    let moved = p.plan();
    assert_eq!(moved.project.name, "Docs");
    assert_eq!(moved.turns.len(), 2);

    assert_eq!(p.decide(&claude, &codex.id, "dismissed").0, 200);
    assert_eq!(p.shown_plan(&codex.id), Value::Null);
    assert!(p.plan().turns.is_empty());
    p.local
        .with(|s, now| assert_eq!(s.open_stops(now).unwrap().len(), 1));
}

/// The team has the repository in a project of its own, with the same plan, and this machine's
/// project becomes part of it. The link, its plan and its turns are of the team's file from then
/// on, and an agent that was told the plan in the old folder still leads to a question.
#[test]
fn the_plan_goes_on_when_this_machines_project_becomes_the_teams() {
    let mut p = Place::new();
    let claude = p.claude_stops_on_the_plan();
    let codex = p.says(Agent::Codex, "codex", "Go on where we were", 10);
    assert_eq!(p.decide(&claude, &codex.id, "linked").0, 200);
    assert_eq!(p.shown_plan(&codex.id), PLAN);
    let mine = p.plan();

    let (was, old) = (p.project.clone(), p.folders.projects().join("shop"));
    let text = std::fs::read_to_string(old.join(PLAN)).unwrap();
    let team = p
        .local
        .with(|s, _| s.create_project("p-team", "Shop", "shop-team"));
    p.project = team.unwrap().id;
    p.writes_file("codex", PLAN, &text);
    p.local
        .with(|s, _| s.adopt_project(&was, "p-team"))
        .unwrap();

    let plan = p.plan();
    assert_eq!(
        (plan.project.id.as_str(), plan.path.as_str()),
        ("p-team", PLAN)
    );
    assert_ne!(plan.file, mine.file);
    assert_eq!(plan.session.unwrap().as_str(), codex.id);
    assert_eq!(p.shown_plan(&codex.id), PLAN);
    assert_eq!(p.shown_plan(&claude.id), PLAN);

    p.hits_limit(Agent::Codex, "codex", 20);
    let codex = p.local.with(|s, now| s.session(&codex.id, now)).unwrap();
    let told = format!("Go on with {}", old.join(PLAN).display());
    p.says(Agent::Cursor, "grok", &told, 30);
    p.edits(Agent::Cursor, "grok", "src/login.rs", 31);
    assert_eq!(p.asked(), [(codex.id, Agent::Cursor, LinkReason::SamePlan)]);
}

#[test]
fn only_a_person_links_and_a_wrong_request_is_refused() {
    let p = Place::new();
    let claude = p.claude_stops_on_the_plan();
    let codex = p.says(Agent::Codex, "codex", "Go on", 10);
    let body = |to: &str, stopped_at: i64| {
        Some(json!({"from": claude.id, "to": to, "stopped_at": stopped_at, "decision": "linked"}))
    };
    let seen = claude.worked_at.0;
    let ask = |surface, body| p.ask_as(surface, "local_link_decide", &[], body);
    let code = |(status, body): (u16, Value)| (status, body["error"]["code"].clone());

    assert_eq!(
        code(ask(Surface::Agent, body(&codex.id, seen))),
        (403, json!("not_allowed"))
    );
    assert_eq!(
        code(ask(Surface::App, body("nobody", seen))),
        (404, json!("not_found"))
    );
    assert_eq!(
        code(ask(Surface::App, body(&claude.id, seen))),
        (400, json!("bad_input"))
    );
    assert_eq!(
        code(ask(Surface::App, body(&codex.id, seen - 1))),
        (409, json!("stale"))
    );
    assert_eq!(
        code(ask(Surface::App, Some(json!({"from": claude.id})))),
        (400, json!("bad_input"))
    );
    assert_eq!(
        code(p.ask_as(Surface::App, "local_session_links", &["nobody"], None)),
        (404, json!("not_found"))
    );
    assert!(p.links().links.is_empty());
    // Sent twice, as after an answer that got lost: the same answer.
    let first = ask(Surface::App, body(&codex.id, seen));
    assert_eq!(first.0, 200, "{}", first.1);
    assert_eq!(ask(Surface::App, body(&codex.id, seen)), first);
}

#[test]
fn the_other_side_offers_the_sessions_its_work_may_come_from() {
    let p = Place::new();
    let claude = p.claude_stops_on_the_plan();
    let old = p.says(Agent::OpenCode, "old", "Something else", 3);
    p.does(Agent::OpenCode, "old", HookEvent::End, 4, |_| {});
    p.says(Agent::Codex, "codex", &format!("Go on with {PLAN}"), 10);
    let codex = p.edits(Agent::Codex, "codex", "tests/login.rs", 12);
    let choices: LinkChoices = p.read("local_session_links", &[&codex.id]);
    assert!(choices.went_on.is_empty());
    // The ones with a reason first, though the other worked later: the session that hit its
    // limit, and the one that wrote the plan.
    let ids: Vec<&str> = choices
        .came_from
        .iter()
        .map(|c| c.other.session.as_str())
        .collect();
    assert_eq!(ids.len(), 3);
    assert_eq!((ids[0], ids[2]), (claude.id.as_str(), old.id.as_str()));
    let first = &choices.came_from[0];
    assert_eq!(
        first.reason.as_ref().and_then(|r| r.known()),
        Some(LinkReason::SamePlan)
    );
    // What a decision about that pair sends is the other session's last work.
    assert_eq!(first.stopped_at, claude.worked_at.into());
    assert_eq!(p.decide(&claude, &codex.id, "linked").0, 200);
}

impl Place {
    /// A prompt in a session of another repository, `name`.
    fn says_in(&self, name: &str, agent: Agent, id: &str, minute: i64) -> store::SessionRow {
        self.does(agent, id, HookEvent::Prompt, minute, |e| {
            e.root_key = format!("path:/work/{name}");
            e.repository_name = name.into();
            e.folder = Some(format!("/work/{name}"));
            e.title = Some(id.into());
        })
    }

    /// Puts a session's repository in the first one's project.
    fn in_the_project(&self, session: &store::SessionRow) {
        self.local
            .with(|s, _| s.set_repository_project(&session.repository_id, &self.project, None))
            .unwrap();
    }

    fn opens(&self, session: &store::SessionRow, path: &str, access: &str, minute: i64) {
        NOW.with(|n| n.store(at(minute).0, Ordering::Relaxed));
        self.local.with(|s, now| {
            s.record_session_access(&session.id, &self.project, path, access, "MCP", now)
                .unwrap()
        });
    }

    /// What the person says about a choice of the picker.
    fn chooses(
        &self,
        (from, to): (&store::SessionRow, &store::SessionRow),
        stopped_at: api::Time,
        more: Value,
    ) -> (u16, Value) {
        let mut body = json!({
            "from": from.id, "to": to.id, "stopped_at": stopped_at, "decision": "linked"
        });
        let more = more.as_object().unwrap().clone();
        body.as_object_mut().unwrap().extend(more);
        self.ask_as(Surface::App, "local_link_decide", &[], Some(body))
    }
}

fn others(list: &[api::local::LinkChoice]) -> Vec<&str> {
    list.iter()
        .map(|c| c.other.title.as_deref().unwrap_or_default())
        .collect()
}

#[test]
fn work_that_goes_on_in_another_repository_of_the_project_is_asked_about() {
    let p = Place::new();
    let claude = p.claude_stops_on_the_plan();
    // `web` is in the project, `blog` in one of its own. Both sessions write the plan.
    let codex = p.says_in("web", Agent::Codex, "codex", 10);
    p.in_the_project(&codex);
    let cursor = p.says_in("blog", Agent::Cursor, "cursor", 11);
    assert!(p.asked().is_empty());
    p.opens(&codex, PLAN, "write", 12);
    p.opens(&cursor, PLAN, "write", 13);
    let ask = [(claude.id.clone(), Agent::Codex, LinkReason::SamePlan)];
    assert_eq!(p.asked(), ask);
    let name = |end: &api::views::LinkEnd| end.repository.as_ref().map(|r| r.name.clone());
    assert_eq!(name(&p.links().suggestions[0].to).as_deref(), Some("web"));

    // The person may choose any of them. rondun has a reason for one.
    let here = p.says(Agent::OpenCode, "opencode", "Fix the colours", 9);
    p.says(Agent::Antigravity, "antigravity", "Fix the door", 8);
    let choices: LinkChoices = p.read("local_session_links", &[&claude.id]);
    assert_eq!(
        others(&choices.went_on),
        ["codex", "Fix the colours", "Fix the door", "cursor"]
    );
    let reasons = choices.went_on.iter().map(|c| c.reason.is_some());
    assert_eq!(reasons.collect::<Vec<_>>(), [true, false, false, false]);
    let names: Vec<_> = choices.went_on.iter().map(|c| name(&c.other)).collect();
    assert_eq!(names, [Some("web".into()), None, None, Some("blog".into())]);

    // A link names both repositories when they are two, and shows the plan there.
    assert_eq!(p.decide(&claude, &cursor.id, "linked").0, 200);
    let link = &p.links().links[0];
    assert_eq!(name(&link.from).as_deref(), Some("shop"));
    assert_eq!(name(&link.to).as_deref(), Some("blog"));
    assert_eq!(p.plan().session.unwrap().as_str(), cursor.id);
    assert_eq!(p.decide(&claude, &cursor.id, "dismissed").0, 200);
    assert_eq!(p.decide(&claude, &here.id, "linked").0, 200);
    let link = &p.links().links[0];
    assert_eq!((name(&link.from), name(&link.to)), (None, None));
}

#[test]
fn a_plan_named_from_its_projects_top_is_the_one_of_the_sessions_own_project() {
    let p = Place::new();
    let path = "plans/colours.md";
    p.says(Agent::ClaudeCode, "claude", "Plan the colours", 1);
    p.writes_file("claude", path, "# Colours\n\n- [ ] Choose them\n");
    let ask = |name: &str, id: &str, minute| {
        p.does(Agent::Codex, id, HookEvent::Prompt, minute, |e| {
            e.root_key = format!("path:/work/{name}");
            e.repository_name = name.into();
            e.prompt = Some(format!("Go on with {path}"));
        })
    };
    let (web, blog) = (ask("web", "in-web", 10), ask("blog", "in-blog", 11));
    p.in_the_project(&web);
    assert_eq!(p.shown_plan(&web.id), path);
    assert_eq!(p.shown_plan(&blog.id), Value::Null);
}

/// Three plans in the project beside the first one's.
const STOCK: &str = "plans/stock.md";
const PRICES: &str = "plans/prices.md";

impl Place {
    /// Plans that somebody else wrote.
    fn has_plans(&self, paths: &[&str]) {
        self.says(Agent::OpenCode, "planner", "Plan the shop", -5);
        for path in paths {
            self.writes_file("planner", path, "# A plan\n\n- [ ] One\n");
        }
    }

    /// The plans that show this session, by project and path.
    fn plans_of(&self, session: &store::SessionRow) -> Vec<(String, String)> {
        let plans: LocalPlans = self.read("local_plans", &[]);
        let mut its = plans.plans;
        its.retain(|p| p.session.as_ref().is_some_and(|s| s.as_str() == session.id));
        its.into_iter().map(|p| (p.project.name, p.path)).collect()
    }
}

#[test]
fn a_session_keeps_the_plan_it_was_started_on_while_it_reads_others() {
    let p = Place::new();
    p.has_plans(&[STOCK, PRICES]);
    let claude = p.says(Agent::ClaudeCode, "claude", &format!("Build {PLAN}"), 1);
    p.opens(&claude, PLAN, "read", 2);
    p.opens(&claude, STOCK, "read", 3);
    p.opens(&claude, PRICES, "read", 4);
    assert_eq!(p.shown_plan(&claude.id), PLAN);
    assert_eq!(p.plans_of(&claude), [("shop".into(), PLAN.into())]);

    // The tool closes the conversation and opens it again: it is still the same work.
    p.does(Agent::ClaudeCode, "claude", HookEvent::End, 5, |_| {});
    let claude = p.says(Agent::ClaudeCode, "claude", "Go on", 6);
    p.opens(&claude, STOCK, "read", 7);
    assert_eq!(p.shown_plan(&claude.id), PLAN);
    assert_eq!(p.plans_of(&claude), [("shop".into(), PLAN.into())]);

    // Asked for another one after it wrote the first: that one, at once.
    p.opens(&claude, PLAN, "write", 8);
    p.says(Agent::ClaudeCode, "claude", &format!("Now {STOCK}"), 9);
    assert_eq!(p.shown_plan(&claude.id), STOCK);
    p.opens(&claude, PLAN, "write", 10);
    assert_eq!(p.shown_plan(&claude.id), PLAN);
}

/// Which of them it works on, nobody can know before it writes. The person who links it still
/// chooses among all of them.
#[test]
fn a_message_that_names_several_plans_ties_its_session_to_none() {
    let p = Place::new();
    p.has_plans(&[STOCK, PRICES]);
    let all = format!("Build {STOCK}, then {PRICES}. See {PLAN} for the colours.");
    let claude = p.says(Agent::ClaudeCode, "claude", &all, 1);
    assert_eq!(p.shown_plan(&claude.id), Value::Null);
    assert_eq!(p.plans_of(&claude), []);
    let choices: LinkChoices = p.read("local_session_links", &[&claude.id]);
    let mut offered: Vec<_> = choices.plans.iter().map(|x| x.path.as_str()).collect();
    offered.sort_unstable();
    assert_eq!(offered, [PLAN, PRICES, STOCK]);

    p.opens(&claude, PRICES, "read", 2);
    assert_eq!(
        p.shown_plan(&claude.id),
        PRICES,
        "nothing says more than this"
    );
    p.writes_file("claude", STOCK, "# Stock\n\n- [x] One\n");
    assert_eq!(p.shown_plan(&claude.id), STOCK);
    // A plan beside a file that is none is one plan.
    p.writes_file("planner", "docs/colours.md", "# Colours\n");
    let docs = p.folders.projects().join("shop/docs/colours.md");
    let both = format!("Build {PRICES} with the colours of {}", docs.display());
    p.says(Agent::ClaudeCode, "claude", &both, 3);
    assert_eq!(p.shown_plan(&claude.id), PRICES);
    // Such a file is what a session works on only as long as no plan is.
    let look = format!("Look at {}", docs.display());
    p.says(Agent::ClaudeCode, "claude", &look, 4);
    assert_eq!(p.shown_plan(&claude.id), PRICES);
    let codex = p.says(Agent::Codex, "codex", &look, 5);
    assert_eq!(p.shown_plan(&codex.id), "docs/colours.md");
}

/// The path of a plan in another project ends in one of the session's own.
#[test]
fn the_full_path_of_a_plan_names_none_of_the_sessions_own_project() {
    let p = Place::new();
    p.has_plans(&[STOCK]);
    p.local.with(|s, now| {
        let docs = s.create_project("p-docs", "Docs", "docs").unwrap().id;
        let by = rules::project_file::VersionSource::Folder;
        let text = "# Stock of paper\n";
        local_core::files::write_text(s, &p.folders, &docs, STOCK, text, None, by, None, now)
            .unwrap();
    });
    let docs = p.folders.projects().join("docs").join(STOCK);
    let claude = p.says(
        Agent::ClaudeCode,
        "claude",
        &format!("Read and implement the plan at {}.", docs.display()),
        1,
    );
    assert_eq!(p.plans_of(&claude), [("Docs".into(), STOCK.into())]);
}

#[test]
fn the_person_chooses_which_plan_goes_with_a_link() {
    let p = Place::new();
    let other = "personal/plans/colours.md";
    p.says(Agent::ClaudeCode, "claude", &format!("Build {PLAN}"), 0);
    p.writes_file("claude", other, "# Colours\n\n- [ ] Choose them\n");
    p.edits(Agent::ClaudeCode, "claude", "src/login.rs", 1);
    let claude = p.hits_limit(Agent::ClaudeCode, "claude", 2);
    let codex = p.says(Agent::Codex, "codex", "Go on where we were", 10);

    // The first one is what a link takes by itself: the plan it wrote, before the one it was
    // given.
    let choices: LinkChoices = p.read("local_session_links", &[&claude.id]);
    let offered: Vec<_> = choices.plans.iter().map(|x| x.path.as_str()).collect();
    assert_eq!(offered, [other, PLAN]);
    let titles: Vec<_> = choices.plans.iter().map(|x| x.title.as_str()).collect();
    assert_eq!(titles, ["Colours", "Login"]);
    assert_eq!(choices.plans[0].project.as_str(), p.project);
    assert!(
        choices.went_on[0].plans.is_empty(),
        "the source is this one"
    );
    let from_there: LinkChoices = p.read("local_session_links", &[&codex.id]);
    let from = &from_there.came_from[0];
    assert_eq!(from.other.session.as_str(), claude.id);
    assert_eq!(from.plans, choices.plans);
    assert!(from_there.plans.is_empty());

    let pair = (&claude, &codex);
    let at = claude.worked_at.into();
    let plan = |i: usize| json!({"plan": choices.plans[i].file});
    let (status, body) = p.chooses(pair, at, json!({"plan": "no-such-file"}));
    assert_eq!((status, &body["error"]["code"]), (409, &json!("stale")));
    assert_eq!(p.shown_plan(&codex.id), Value::Null, "nothing was linked");
    assert_eq!(p.chooses(pair, at, plan(1)).0, 200);
    assert_eq!(p.shown_plan(&codex.id), PLAN);
    // Sent again without one, it stays. Another one takes its place.
    assert_eq!(p.chooses(pair, at, json!({})).0, 200);
    assert_eq!(p.shown_plan(&codex.id), PLAN);
    assert_eq!(p.chooses(pair, at, plan(0)).0, 200);
    assert_eq!(p.shown_plan(&codex.id), other);
    assert_eq!(p.links().links.len(), 1);
}

#[test]
fn a_stop_the_person_came_back_from_is_linked_later_as_history() {
    let p = Place::new();
    p.says(Agent::ClaudeCode, "claude", "Fix the colours", 0);
    let session = p.id("claude");
    let session = p.local.with(|s, now| s.session(&session, now)).unwrap();
    let plan = p.saves_plan(&session, "Choose them").expect("a new plan");
    let stopped = p.hits_limit(Agent::ClaudeCode, "claude", 2);
    p.says(Agent::Codex, "codex", "Go on where we were", 10);
    let codex = p.edits(Agent::Codex, "codex", "src/colours.rs", 12);
    // Back in Claude Code before anything was linked.
    p.says(Agent::ClaudeCode, "claude", "Go on", 200);
    let claude = p.hits_limit(Agent::ClaudeCode, "claude", 210);

    let choices: LinkChoices = p.read("local_session_links", &[&claude.id]);
    assert_eq!(choices.went_on.len(), 1);
    let before = &choices.went_on[0];
    assert_eq!(before.other.session.as_str(), codex.id);
    assert_eq!(before.stopped_at, stopped.worked_at.into());
    assert_eq!(before.back_at, Some(at(200).into()));
    assert!(before.reason.is_none());
    let from_there: LinkChoices = p.read("local_session_links", &[&codex.id]);
    let from = from_there.came_from.last().unwrap();
    assert_eq!(from.other.session.as_str(), claude.id);
    assert_eq!(
        (from.stopped_at, from.back_at),
        (before.stopped_at, before.back_at)
    );
    assert_eq!(from.plans.len(), 1);

    let link = |back_at: Option<api::Time>| {
        p.chooses(
            (&claude, &codex),
            before.stopped_at,
            json!({"back_at": back_at}),
        )
    };
    assert_eq!(link(None).0, 409, "it worked again since");
    assert_eq!(link(Some(at(199).into())).0, 409, "no such stop");
    let (status, body) = link(before.back_at);
    assert_eq!(status, 200, "{body}");
    let links = p.links();
    assert_eq!(links.links.len(), 1);
    let made = &links.links[0];
    assert_eq!((made.current, made.back_at), (false, before.back_at));
    assert_eq!(
        (made.pause_reason.as_ref(), made.limit_resets_at),
        (None, None)
    );
    p.local.with(|s, now| {
        let stop = s.open_stops(now).unwrap().remove(0);
        assert_eq!(
            (stop.session.as_str(), stop.notified_at),
            (&*claude.id, None)
        );
    });

    // The work went there and came back, and Claude Code has the plan.
    let shown = |p: &Place| {
        let plans: LocalPlans = p.read("local_plans", &[]);
        let mut all = plans.plans.into_iter();
        all.find(|x| x.file.as_str() == plan).unwrap()
    };
    let turns: Vec<_> = shown(&p)
        .turns
        .iter()
        .map(|t| (t.agent.known().unwrap(), (t.at.0 - T0) / MIN))
        .collect();
    assert_eq!(
        turns,
        [
            (Agent::ClaudeCode, 0),
            (Agent::Codex, 0),
            (Agent::ClaudeCode, 200)
        ]
    );
    assert_eq!(shown(&p).session.unwrap().as_str(), claude.id);
    assert_eq!(p.step(&codex.id), "Choose them", "it has no other plan");
    // Codex works on, on something else: the plan stays where it is.
    p.says(Agent::Codex, "codex", "Now the door", 220);
    assert_eq!(shown(&p).session.unwrap().as_str(), claude.id);
    let door = p.saves_plan(&codex, "Paint the door").expect("a new plan");
    assert_ne!(door, plan);
    assert_eq!(p.step(&codex.id), "Paint the door");
    // And Claude Code changes its plan in place, as nothing took it away.
    assert_eq!(p.saves_plan(&claude, "Choose two"), Some(plan.clone()));
}

impl Place {
    /// `(agent, minute)` of every turn of a plan.
    fn turns_of(&self, file: &str) -> Vec<(Agent, i64)> {
        let plans: LocalPlans = self.read("local_plans", &[]);
        let plan = plans.plans.into_iter().find(|p| p.file.as_str() == file);
        let turns = plan.expect("a plan").turns.into_iter();
        turns
            .map(|t| (t.agent.known().unwrap(), (t.at.0 - T0) / MIN))
            .collect()
    }

    fn file_at(&self, path: &str) -> String {
        let file = self.local.with(|s, _| s.file_at(&self.project, path));
        file.unwrap().expect("a file").id
    }

    /// The plans Claude Code may hand on: for a link of its present stop, and for one of the
    /// earlier stop that ended at minute 200, while Codex worked. Both ends offer the same.
    fn plans_of_claude(&self) -> (Vec<String>, Vec<String>) {
        let files = |plans: &[api::local::LinkPlan]| -> Vec<String> {
            plans.iter().map(|x| x.file.to_string()).collect()
        };
        let (claude, codex) = (self.id("claude"), self.id("codex"));
        let here: LinkChoices = self.read("local_session_links", &[&claude]);
        let there: LinkChoices = self.read("local_session_links", &[&codex]);
        let at_stop = |list: &[api::local::LinkChoice], other: &str| {
            let mut list = list.iter();
            let back_at = Some(at(200).into());
            let c = list.find(|c| c.back_at == back_at && c.other.session.as_str() == other);
            files(&c.expect("the earlier stop").plans)
        };
        let then = at_stop(&here.went_on, &codex);
        assert_eq!(at_stop(&there.came_from, &claude), then);
        (files(&here.plans), then)
    }
}

/// Claude Code plans the colours and stops at minute 2. Codex goes on with them. The person comes
/// back to Claude Code at minute 200 and plans the door there.
#[test]
fn a_link_of_an_earlier_stop_takes_the_plan_of_that_stop() {
    for saves in [false, true] {
        let p = Place::new();
        let plans = |name: &str, minute: i64| {
            let claude = p.says(Agent::ClaudeCode, "claude", &format!("Plan {name}"), minute);
            if saves {
                return p.saves_plan(&claude, name).expect("a new plan");
            }
            let path = format!("personal/plans/{name}.md");
            p.writes_file("claude", &path, &format!("# {name}\n\n- [ ] One\n"));
            p.file_at(&path)
        };
        let colours = plans("colours", 0);
        let stopped = p.hits_limit(Agent::ClaudeCode, "claude", 2);
        p.says(Agent::Codex, "codex", "Go on where we were", 10);
        let path = p.local.with(|s, _| s.file(&colours)).unwrap().path;
        p.writes_file("codex", &path, "# colours\n\n- [x] One\n");
        let codex = p.edits(Agent::Codex, "codex", "src/colours.rs", 12);
        let claude = p.says(Agent::ClaudeCode, "claude", "Now the door", 200);
        let door = plans("door", 201);
        assert_ne!(door, colours);

        let (now, then) = p.plans_of_claude();
        assert_eq!(now[0], door, "saves: {saves}");
        assert_eq!(then, [&*colours], "saves: {saves}");

        let link = |plan: Value| {
            let more = json!({"back_at": at(200).0, "plan": plan});
            p.chooses((&claude, &codex), stopped.worked_at.into(), more)
        };
        let (status, body) = link(json!(door));
        assert_eq!((status, &body["error"]["code"]), (409, &json!("stale")));
        assert_eq!(link(Value::Null).0, 200);
        let there_and_back = [
            (Agent::ClaudeCode, 0),
            (Agent::Codex, 0),
            (Agent::ClaudeCode, 200),
        ];
        assert_eq!(p.turns_of(&colours), there_and_back, "saves: {saves}");
        assert_eq!(p.turns_of(&door), [], "saves: {saves}");
    }
}

#[test]
fn a_link_of_a_stop_with_no_plan_takes_none_also_when_both_work_on_one_later() {
    let p = Place::new();
    let door = "personal/plans/door.md";
    p.says(Agent::ClaudeCode, "claude", "Fix the login", 0);
    let stopped = p.hits_limit(Agent::ClaudeCode, "claude", 2);
    let codex = p.says(Agent::Codex, "codex", "Go on where we were", 10);
    let claude = p.says(Agent::ClaudeCode, "claude", "Now the door", 200);
    p.writes_file("claude", door, "# Door\n\n- [ ] Paint it\n");
    let file = p.file_at(door);
    assert_eq!(p.plans_of_claude(), (vec![file.clone()], vec![]));
    let (status, body) = p.chooses(
        (&claude, &codex),
        stopped.worked_at.into(),
        json!({"back_at": at(200).0}),
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(p.shown_plan(&codex.id), Value::Null);
    p.says(Agent::Codex, "codex", &format!("Read {door}"), 300);
    assert_eq!(p.shown_plan(&codex.id), door);
    assert_eq!(p.turns_of(&file), [], "this plan never moved");
}

/// Every other way a session gets a plan, once before the stop and once after it ended.
#[test]
fn the_plans_of_an_earlier_stop_are_those_named_opened_or_linked_by_then() {
    let door = "personal/plans/door.md";
    type Gets = fn(&Place, &str, i64);
    let ways: [(&str, Gets); 3] = [
        ("named", |p, path, minute| {
            p.says(
                Agent::ClaudeCode,
                "claude",
                &format!("Build {path}"),
                minute,
            );
        }),
        ("opened", |p, path, minute| {
            let claude = p.says(Agent::ClaudeCode, "claude", "Look at the plan", minute);
            p.opens(&claude, path, "read", minute);
        }),
        // Cursor's work comes to it: the second time while Claude Code is stopped.
        ("linked", |p, path, minute| {
            let id = format!("cursor-{minute}");
            let worked = if minute > 2 { 100 } else { minute - 1 };
            p.says(Agent::Cursor, &id, &format!("Build {path}"), worked);
            let cursor = p.hits_limit(Agent::Cursor, &id, worked);
            let claude = p.says(Agent::ClaudeCode, "claude", "Go on here", minute);
            assert_eq!(p.decide(&cursor, &claude.id, "linked").0, 200);
        }),
    ];
    for (way, gets) in ways {
        let p = Place::new();
        p.says(Agent::OpenCode, "planner", "Plan the door", -5);
        p.writes_file("planner", door, "# Door\n\n- [ ] Paint it\n");
        let (login, door_file) = (p.file_at(PLAN), p.file_at(door));
        gets(&p, PLAN, 1);
        p.hits_limit(Agent::ClaudeCode, "claude", 2);
        p.says(Agent::Codex, "codex", "Go on where we were", 10);
        p.says(Agent::ClaudeCode, "claude", "I am back", 200);
        gets(&p, door, 201);
        let (now, then) = p.plans_of_claude();
        assert_eq!(now, [&*door_file, &*login], "{way}");
        assert_eq!(then, [&*login], "{way}");
    }
}

#[test]
fn the_plans_of_an_earlier_stop_come_in_the_order_they_had_then() {
    let door = "personal/plans/door.md";
    // Those it wrote are its work item's too.
    for access in ["read", "write"] {
        let p = Place::new();
        p.says(Agent::OpenCode, "planner", "Plan the door", -5);
        p.writes_file("planner", door, "# Door\n\n- [ ] Paint it\n");
        let opens = |path: &str, minute: i64| {
            let claude = p.says(Agent::ClaudeCode, "claude", "Go on", minute);
            if access == "write" {
                // The file is kept a moment after its hook.
                NOW.with(|n| n.fetch_add(1000, Ordering::Relaxed));
                p.writes_file("claude", path, &format!("# Changed at {minute}\n"));
            } else {
                p.opens(&claude, path, access, minute);
            }
        };
        opens(door, 0);
        opens(PLAN, 1);
        p.hits_limit(Agent::ClaudeCode, "claude", 2);
        p.says(Agent::Codex, "codex", "Go on where we were", 10);
        p.says(Agent::ClaudeCode, "claude", "I am back", 200);
        opens(door, 201);
        let (login, door) = (p.file_at(PLAN), p.file_at(door));
        let (now, then) = p.plans_of_claude();
        assert_eq!(now, [&*door, &*login], "{access}");
        assert_eq!(then, [&*login, &*door], "{access}");
    }
}

/// Another session writes the plans of the item: the claim is all that ties them to this one.
#[test]
fn a_plan_of_its_work_item_counts_for_an_earlier_stop_when_it_had_both_by_then() {
    // It holds the item all the time, loses it while it is stopped, or takes it afterwards.
    for (which, had) in [("holds", true), ("lost", true), ("takes later", false)] {
        let p = Place::new();
        p.says(Agent::OpenCode, "planner", "Fix the login", -5);
        let planner = p.edits(Agent::OpenCode, "planner", "src/login.rs", -4);
        let item = p.local.with(|s, now| {
            let claim = s.held_claim(&planner.id, now)?.expect("an item");
            s.release(&planner.id, Surface::App, now)?;
            s.item(&claim.item_id, now)
        });
        let item = item.unwrap();
        let plans_it = |name: &str, minute: i64| {
            p.says(Agent::OpenCode, "planner", "Plan it", minute);
            let path = format!("personal/plans/{name}.md");
            let line = format!("Session s_1, OpenCode. Item \"{}\". It is new.", item.title);
            p.writes_file("planner", &path, &format!("# Plan\n\n{line}\n"));
            p.file_at(&path)
        };
        let claude = p.says(Agent::ClaudeCode, "claude", "Go on", 0);
        let takes = || {
            p.local.with(|s, now| {
                s.release(&claude.id, Surface::App, now).unwrap();
                s.claim(&item.id, &claude.id, None, Surface::App, now)
                    .unwrap();
            })
        };
        if had {
            takes();
        }
        let before = plans_it("login-1", 1);
        p.edits(Agent::ClaudeCode, "claude", "src/login.rs", 2);
        p.hits_limit(Agent::ClaudeCode, "claude", 2);
        p.says(Agent::Codex, "codex", "Go on where we were", 10);
        p.says(Agent::ClaudeCode, "claude", "I am back", 200);
        if which != "holds" {
            takes();
        }
        let after = plans_it("login-2", 201);
        let (now, then) = p.plans_of_claude();
        assert_eq!(now, [&*after, &*before], "{which}");
        let expected = if had { vec![before] } else { Vec::new() };
        assert_eq!(then, expected, "{which}");
    }
}

/// Claude Code stops at minute 2, with or without a plan of its own. Codex takes its work item at
/// minute 30 and plans it anew.
#[test]
fn a_plan_made_for_its_work_item_during_an_earlier_stop_is_the_other_sessions() {
    for had_one in [false, true] {
        let p = Place::new();
        let path = "personal/plans/colours.md";
        let first = p.says(Agent::ClaudeCode, "claude", "Fix the colours", 0);
        let stopped = p.edits(Agent::ClaudeCode, "claude", "src/colours.rs", 1);
        p.hits_limit(Agent::ClaudeCode, "claude", 2);
        if had_one {
            // The tool's last change, kept after the hook told of it.
            p.writes_file("claude", path, "# Colours\n\n- [ ] Choose them\n");
        }
        let codex = p.says(Agent::Codex, "codex", "Take the item", 30);
        p.local.with(|s, now| {
            let item = s.held_claim(&first.id, now).unwrap().map(|c| c.item_id);
            let item = item.or(s.item_held_between(&first.id, at(0), at(2)).unwrap());
            s.claim(&item.unwrap(), &codex.id, None, Surface::Agent, now)
                .unwrap();
        });
        let made = p.saves_plan(&codex, "Paint them red").expect("a new plan");
        if had_one {
            // It changes the first one too: that is still the plan the stop was in.
            p.writes_file("codex", path, "# Colours\n\n- [x] Choose them\n");
        }
        p.edits(Agent::Codex, "codex", "src/colours.rs", 32);
        let claude = p.says(Agent::ClaudeCode, "claude", "I am back", 200);
        let colours: Vec<String> = had_one.then(|| p.file_at(path)).into_iter().collect();
        assert_eq!(p.plans_of_claude().1, colours);

        let more = json!({"back_at": at(200).0});
        let (status, body) = p.chooses((&claude, &codex), stopped.worked_at.into(), more);
        assert_eq!(status, 200, "{body}");
        assert_eq!(p.turns_of(&made), [], "had one: {had_one}");
        for file in &colours {
            let there_and_back = [
                (Agent::ClaudeCode, 0),
                (Agent::Codex, 1),
                (Agent::ClaudeCode, 200),
            ];
            assert_eq!(p.turns_of(file), there_and_back);
        }
    }
}

#[test]
fn a_saved_plan_moved_during_an_earlier_stop_is_still_the_one_of_that_stop() {
    let p = Place::new();
    let claude = p.says(Agent::ClaudeCode, "claude", "Fix the colours", 0);
    let saved = p.saves_plan(&claude, "Choose them").expect("a new plan");
    p.hits_limit(Agent::ClaudeCode, "claude", 2);
    p.edits(Agent::Codex, "codex", "src/colours.rs", 20);
    p.moves_to_docs(&saved);
    p.says(Agent::ClaudeCode, "claude", "I am back", 200);
    let (now, then) = p.plans_of_claude();
    assert_eq!(now.len(), 1);
    assert_eq!(then, now);
}

#[test]
fn a_deleted_plan_isnt_offered_and_goes_with_no_link() {
    let p = Place::new();
    let claude = p.says(Agent::ClaudeCode, "claude", "Fix the colours", 0);
    let saved = p.saves_plan(&claude, "Choose them").expect("a new plan");
    p.says(Agent::ClaudeCode, "claude", &format!("No, build {PLAN}"), 1);
    let seen = p.local.with(|s, _| s.file(&saved)).unwrap().disk_sha256;
    let (status, body) = p.ask_as(
        Surface::App,
        "local_project_files_delete",
        &[&p.project],
        Some(json!({"files": [{"file": saved, "seen": seen}]})),
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["results"][0]["error"], Value::Null, "{body}");
    let claude = p.hits_limit(Agent::ClaudeCode, "claude", 2);
    let codex = p.says(Agent::Codex, "codex", "Go on where we were", 10);
    let choices: LinkChoices = p.read("local_session_links", &[&claude.id]);
    let offered: Vec<_> = choices.plans.iter().map(|x| x.path.as_str()).collect();
    assert_eq!(offered, [PLAN]);
    assert_eq!(p.decide(&claude, &codex.id, "linked").0, 200);
    assert_eq!(p.shown_plan(&codex.id), PLAN);
}

#[test]
fn the_questions_may_be_turned_off_and_the_person_still_links() {
    let p = Place::new();
    let claude = p.claude_stops_on_the_plan();
    p.says(Agent::Codex, "codex", &format!("Go on with {PLAN}"), 10);
    let codex = p.edits(Agent::Codex, "codex", "tests/login.rs", 12);
    assert_eq!(p.asked().len(), 1);
    let set = |questions: &str| {
        let settings: Value = p.read("local_settings", &[]);
        let mut change = json!({"seen_version": settings["version"], "link_questions": questions});
        for name in ["continue_with", "team_features", "share_counts"] {
            change[name] = settings[name].clone();
        }
        let answer = p.ask_as(Surface::App, "local_settings_change", &[], Some(change));
        assert_eq!(answer.0, 200, "{}", answer.1);
        assert_eq!(answer.1["link_questions"], questions);
    };
    set("off");
    assert!(p.asked().is_empty());
    let choices: LinkChoices = p.read("local_session_links", &[&claude.id]);
    let reason = choices.went_on[0].reason.as_ref();
    assert_eq!(reason.and_then(|r| r.known()), Some(LinkReason::SamePlan));
    set("on");
    assert_eq!(p.asked().len(), 1);
    set("off");
    assert_eq!(p.decide(&claude, &codex.id, "linked").0, 200);
    assert!(p.links().links[0].current);
}

#[test]
fn a_link_says_who_may_remove_it() {
    let p = Place::new();
    let claude = p.claude_stops_on_the_plan();
    let codex = p.says(Agent::Codex, "codex", "Go on", 10);
    assert_eq!(p.decide(&claude, &codex.id, "linked").0, 200);
    for (surface, allowed) in [(Surface::App, true), (Surface::Agent, false)] {
        let (_, body) = p.ask_as(surface, "local_sessions_summary", &[], None);
        let actions = &body["links"]["links"][0]["actions"];
        assert_eq!(actions[0]["action"], "remove_link", "{actions}");
        assert_eq!(actions[0]["allowed"], allowed, "{actions}");
    }
}

/// The team server knows the sessions of a team's repository but the ones its join left behind.
#[test]
fn the_picker_says_which_pairs_the_team_gets() {
    let p = Place::new();
    p.says(Agent::OpenCode, "left", "Something old", 1);
    let left = p.does(Agent::OpenCode, "left", HookEvent::End, 1, |e| e.seq += 1);
    let r = p.repository.clone();
    p.local.with(|s, now| {
        let history = rules::moves::MoveHistory::FromNow;
        let seq = s.start_join_with(&r, "acme", &[], history, now).unwrap();
        let answer = api::requests::JoinAnswer {
            server_time: now.into(),
            repository: api::RepositoryId::new(&r),
            items: vec![],
            skipped: vec![],
        };
        s.join_answered(seq, &answer, now).unwrap();
    });
    p.says(Agent::Cursor, "cursor", "Go on", 2);
    let web = p.says_in("web", Agent::Codex, "codex", 3);
    let claude = p.hits_limit(Agent::ClaudeCode, "claude", 5);
    let gets = |session: &str| -> Vec<(String, bool)> {
        let choices: LinkChoices = p.read("local_session_links", &[session]);
        let mut all: Vec<_> = choices.went_on.iter().chain(&choices.came_from).collect();
        all.sort_by_key(|c| c.other.title.clone());
        all.iter()
            .map(|c| (c.other.title.clone().unwrap_or_default(), c.in_team))
            .collect()
    };
    let known = gets(&claude.id);
    let in_team = |title: &str| known.iter().find(|(t, _)| t == title).unwrap().1;
    assert!(in_team("Go on"));
    assert!(!in_team("Something old"), "the join left it behind");
    assert!(!in_team("codex"), "its repository is only here");
    assert!(gets(&web.id).iter().all(|(_, in_team)| !in_team));
    assert!(gets(&left.id).iter().all(|(_, in_team)| !in_team));
}
