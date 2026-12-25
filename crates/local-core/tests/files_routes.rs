//! The local socket's project routes (plan 07, 4.6 and 11.3), answered from the store and the
//! folder.

use api::Word;
use local_core::local::ApiCall;
use local_core::local_routes::LocalRoutes;
use local_core::stored::StoreLocal;
use rules::Millis;
use rules::actions::Surface;
use rules::session::{Agent, HookEvent};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use store::Store;
use testkit::server::new_id;

const T0: Millis = Millis(1_800_000_000_000);

fn now() -> Millis {
    T0
}

struct Temp(PathBuf);

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Setup {
    _home: Temp,
    local: Arc<StoreLocal>,
    routes: LocalRoutes,
    folders: platform::Folders,
    project: String,
    repository: String,
}

impl Setup {
    /// A repository of this machine with its project, one file in it, and a scan done.
    fn new() -> Setup {
        let root = std::env::temp_dir().join(format!("as-files-routes-{}", new_id()));
        std::fs::create_dir_all(&root).unwrap();
        let vars = platform::Vars {
            rondun_home: Some(root.clone()),
            user_id: Some("test".into()),
            ..platform::Vars::default()
        };
        let folders = platform::Folders::resolve(platform::Os::current(), &vars).unwrap();
        std::fs::create_dir_all(folders.data()).unwrap();
        let store = Store::open(&folders.data().join(store::FILE_NAME)).unwrap();
        let local = Arc::new(StoreLocal::new(store, now));
        local.keep_files_in(folders.clone());
        let event = store::Event {
            root_key: "path:/work/shop".into(),
            repository_name: "shop".into(),
            agent: Word(Agent::ClaudeCode),
            external_id: "c1".into(),
            parent_id: None,
            event: Word(HookEvent::Start),
            reason: None,
            attended: None,
            at: T0.0,
            seq: 1,
            paths: vec![],
            tool_digests: vec![],
            title: None,
            repeat_key: None,
            ran_shell: false,
            carries_context: true,
            takes_waiting: true,
            transcript_path: None,
            prompt: None,
            folder: Some("/work/shop".into()),
            limit_resets_at: None,
            tool: None,
        };
        let session = local
            .with(|s, now| s.apply_event(&event, now))
            .unwrap()
            .session
            .unwrap();
        let (project, repository) = local
            .try_with(|s, now| {
                let p = local_core::files::project_of_repository(
                    s,
                    &folders,
                    &session.repository_id,
                    now,
                )
                .unwrap();
                local_core::files::write_text(
                    s,
                    &folders,
                    &p.id,
                    "notes.md",
                    "one",
                    None,
                    rules::project_file::VersionSource::Tool,
                    Some(&session.id),
                    now,
                )
                .unwrap();
                (p.id, session.repository_id.clone())
            })
            .unwrap();
        let routes = LocalRoutes {
            setup: Err("no settings files in this test".into()),
            facts: local.clone(),
            now,
        };
        Setup {
            _home: Temp(root),
            local,
            routes,
            folders,
            project,
            repository,
        }
    }

    fn ask(&self, name: &str, params: &[&str], body: Option<Value>) -> (u16, Value) {
        self.ask_as(Surface::App, name, params, body)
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

    fn file_id(&self) -> String {
        self.local
            .try_with(|s, _| s.file_at(&self.project, "notes.md").unwrap().unwrap().id)
            .unwrap()
    }
}

/// Following is a person's decision, and a project only on this machine is never turned off.
#[test]
fn follow_goes_through_the_rule() {
    let s = Setup::new();
    let p = s.project.as_str();
    let follow_now = || {
        s.local
            .try_with(|st, _| st.project(p).unwrap().follow)
            .unwrap()
    };
    let off = || Some(json!({"follow": "off"}));

    let (status, body) = s.ask("local_project_follow", &[p], off());
    assert_eq!(status, 403, "{body}");
    assert_eq!(body["error"]["code"], "not_allowed");
    assert_eq!(
        body["error"]["message"],
        rules::project::ONLY_ON_THIS_MACHINE
    );
    assert_eq!(follow_now(), rules::project::Follow::On);

    let (status, body) = s.ask("local_project_share", &[p], Some(json!({"team": "t-1"})));
    assert_eq!(status, 200, "{body}");
    let (status, body) = s.ask_as(Surface::Agent, "local_project_follow", &[p], off());
    assert_eq!(status, 403, "an agent can't turn it off: {body}");
    assert_eq!(body["error"]["code"], "not_allowed");
    assert_eq!(follow_now(), rules::project::Follow::On);

    // No pass goes over a project that isn't followed: what stopped the last one is over.
    let why = rules::Refusal::with_message(rules::Code::LocalStore, "a pass failed");
    s.local
        .try_with(|st, _| st.set_stopped(p, Some(&why)).unwrap())
        .unwrap();
    let (_, body) = s.ask("local_projects", &[], None);
    assert_eq!(body["projects"][0]["stopped"]["message"], "a pass failed");

    let (status, body) = s.ask("local_project_follow", &[p], off());
    assert_eq!(status, 200, "{body}");
    assert_eq!(follow_now(), rules::project::Follow::Off);
    assert!(body["stopped"].is_null(), "{body}");
}

#[test]
fn each_local_files_route_answers() {
    let s = Setup::new();
    let p = s.project.as_str();
    let file = s.file_id();
    let mut answered = Vec::new();

    let (status, body) = s.ask("local_projects", &[], None);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["projects"][0]["project"]["name"], "shop");
    assert_eq!(body["projects"][0]["counts"]["files"], 1);
    assert!(body["server_time"].is_number());
    answered.push("local_projects");

    let (status, body) = s.ask("local_project_files", &[p], None);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["files"][0]["path"], "notes.md");
    answered.push("local_project_files");

    let (status, body) = s.ask("local_project_file_versions", &[p, &file], None);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["versions"][0]["n"], 1);
    assert_eq!(body["versions"][0]["kept"], true);
    answered.push("local_project_file_versions");

    // Restore needs what the person saw on disk.
    let seen = body["file"]["seen"].clone();
    local_core::files::write_text(
        &mut Store::open(&s.folders.data().join(store::FILE_NAME)).unwrap(),
        &s.folders,
        p,
        "notes.md",
        "two",
        seen.as_str(),
        rules::project_file::VersionSource::Tool,
        None,
        T0,
    )
    .unwrap();
    let (status, body) = s.ask(
        "local_project_file_restore",
        &[p, &file],
        Some(json!({"n": 1, "seen": local_core::files::blobs::sha256_hex(b"two")})),
    );
    assert_eq!(status, 200, "{body}");
    let folder = s
        .local
        .try_with(|st, _| local_core::files::folder_of(&s.folders, &st.project(p).unwrap()))
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(folder.join("notes.md")).unwrap(),
        "one"
    );
    answered.push("local_project_file_restore");

    // A file that isn't a conflict copy has no two versions to answer.
    let (status, body) = s.ask(
        "local_project_file_resolve",
        &[p, &file],
        Some(json!({"answer": "keep_both"})),
    );
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["error"]["code"], "wrong_state");
    answered.push("local_project_file_resolve");

    let (status, body) = s.ask("local_project_sync", &[p], None);
    assert_eq!(status, 200, "{body}");
    answered.push("local_project_sync");

    // Deleting files from the app removes them from the folder.
    let (status, body) = s.ask(
        "local_project_files_delete",
        &[p],
        Some(json!({"files": [{"file": file, "seen": local_core::files::blobs::sha256_hex(b"one")}]})),
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["results"][0]["id"], file.as_str());
    assert!(body["results"][0]["error"].is_null(), "{body}");
    assert!(!folder.join("notes.md").exists());
    answered.push("local_project_files_delete");

    // The folder is in place: there is nothing to decide.
    let (status, body) = s.ask(
        "local_project_folder",
        &[p],
        Some(json!({"decision": "put_back", "seen": "ok"})),
    );
    assert_eq!(status, 409, "{body}");
    answered.push("local_project_folder");

    let (status, body) = s.ask("local_project_share", &[p], Some(json!({"team": "t-1"})));
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["home"], "joining");
    answered.push("local_project_share");

    // On its way to a team, the project can stop being synced here.
    let (status, body) = s.ask("local_project_follow", &[p], Some(json!({"follow": "off"})));
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["follow"], "off");
    answered.push("local_project_follow");

    let other = new_id();
    let (status, body) = s.ask(
        "local_repository_project",
        &[&s.repository],
        Some(json!({"project": other, "name": "shop-notes", "seen": p})),
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["project"]["name"], "shop-notes");
    answered.push("local_repository_project");

    // A shortcut from shop into another project of this machine, then removed.
    let brand = s
        .local
        .try_with(|st, _| st.create_project(&new_id(), "brand", "brand").unwrap())
        .unwrap();
    let shortcut = new_id();
    let (status, body) = s.ask(
        "local_shortcut",
        &[&s.repository, &shortcut],
        Some(json!({"source": brand.id, "prefix": "design/"})),
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["status"], "active");
    answered.push("local_shortcut");
    let (status, body) = s.ask("local_shortcut_remove", &[&s.repository, &shortcut], None);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["status"], "removed");
    answered.push("local_shortcut_remove");

    let (status, body) = s.ask("local_repository_project_remove", &[&s.repository], None);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["project"]["name"], "shop-notes");
    assert!(
        s.local
            .try_with(|st, _| st.project_of(&s.repository).unwrap())
            .unwrap()
            .is_none()
    );
    answered.push("local_repository_project_remove");

    let mut all: Vec<&str> = api::routes::LOCAL_PROJECT_ROUTES.to_vec();
    all.sort_unstable();
    answered.sort_unstable();
    assert_eq!(answered, all);
}

#[test]
fn a_folder_decision_with_an_old_seen_state_is_409() {
    let s = Setup::new();
    let p = s.project.as_str();
    let folder = s
        .local
        .try_with(|st, _| local_core::files::folder_of(&s.folders, &st.project(p).unwrap()))
        .unwrap();
    std::fs::remove_dir_all(&folder).unwrap();
    s.local.with(|st, _| {
        st.folder_move(
            p,
            rules::project::FolderMove::NotFound,
            rules::project::FolderState::Ok,
        )
        .unwrap();
    });
    let (status, body) = s.ask(
        "local_project_folder",
        &[p],
        Some(json!({"decision": "delete_them", "seen": "many_missing"})),
    );
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["error"]["code"], "stale");
    // The answer carries the project as it is, and nothing was decided.
    assert_eq!(body["current"]["about"], "local_project");
    assert_eq!(body["current"]["folder_state"], "missing");
    assert_eq!(body["current"]["missing"]["count"], 1);
    let file = s
        .local
        .try_with(|st, _| st.file_at(p, "notes.md").unwrap().unwrap())
        .unwrap();
    assert!(file.on_disk, "no delete was recorded");
    // With what the person saw, it is decided.
    let (status, body) = s.ask(
        "local_project_folder",
        &[p],
        Some(json!({"decision": "put_back", "seen": "missing"})),
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["folder_state"], "ok");
    assert_eq!(
        std::fs::read_to_string(folder.join("notes.md")).unwrap(),
        "one"
    );
}

#[test]
fn new_local_routes_add_folder_create_file_and_summarize_plan_and_workspace() {
    let s = Setup::new();
    let p = s.project.as_str();

    // Create a new file via local_project_file_create.
    let (status, body) = s.ask(
        "local_project_file_create",
        &[p],
        Some(json!({"path": "docs/spec.md", "content": "# Spec\n\nDetails.\n"})),
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["path"], "docs/spec.md");
    let spec_id = body["id"].as_str().unwrap().to_owned();

    // Read file content back via local_project_file_content.
    let (status, content) = s.ask("local_project_file_content", &[p, &spec_id], None);
    assert_eq!(status, 200, "{content}");
    assert_eq!(content["text"], "# Spec\n\nDetails.\n");
    assert_eq!(content["binary"], false);
    assert_eq!(content["truncated"], false);

    // Creating the same path again refuses with 409 stale.
    let (status, _) = s.ask(
        "local_project_file_create",
        &[p],
        Some(json!({"path": "docs/spec.md", "content": "duplicate"})),
    );
    assert_eq!(status, 409);

    // Cache a team name and verify share_to / team_name resolve it instead of showing the raw UUID.
    s.local.with(|st, now| {
        st.upsert_team(
            &store::TeamCacheRow {
                id: "team-acme-1".into(),
                name: "Acme".into(),
                role: rules::people::Role::Owner,
                is_personal: false,
                updated_at: now,
                cloud: None,
            },
            now,
        )
        .unwrap();
    });

    // Add a plain non-git folder and join it to team-acme-1.
    let plain = s._home.0.join("plain-notes");
    std::fs::create_dir_all(&plain).unwrap();
    let (status, body) = s.ask(
        "local_repository_add",
        &[],
        Some(json!({
            "folder": plain.to_string_lossy(),
            "team": "team-acme-1",
            "project_name": "Notes Hub"
        })),
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["is_git"], false);
    assert_eq!(body["team"], "team-acme-1");
    let added_repo_id = body["repository"]["id"].as_str().unwrap().to_owned();

    // local_projects now shows resolved team_name = "Acme" on Notes Hub.
    let (status, body) = s.ask("local_projects", &[], None);
    assert_eq!(status, 200, "{body}");
    let notes_proj = body["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|pr| pr["project"]["name"] == "Notes Hub")
        .expect("Notes Hub created");
    assert!(std::path::Path::new(notes_proj["folder"].as_str().unwrap()).ends_with("notes-hub"));
    assert_eq!(notes_proj["team_name"], "Acme");

    // Leave and re-join via local routes.
    let (status, body) = s.ask("local_repository_leave", &[&added_repo_id], None);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["repository"]["home"], "machine");
    let (status, body) = s.ask(
        "local_repository_join",
        &[&added_repo_id],
        Some(json!({"team": "team-acme-1", "share_project": true})),
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["team"], "team-acme-1");

    // Save a session plan and verify local_session_plan, local_session_workspace, and summary.
    let session_id = s
        .local
        .try_with(|st, now| st.open_sessions(&s.repository, now).unwrap()[0].id.clone())
        .unwrap();
    s.local.with(|st, now| {
        local_core::files::save_session_plan(
            st,
            &s.folders,
            &session_id,
            "# Plan\n\n## Plan (approved)\n\n- [x] Build API\n- [ ] (doing) Wire desktop UI\n- [ ] Ship release\n",
            now,
        )
        .unwrap();
    });

    let (status, body) = s.ask("local_session_plan", &[&session_id], None);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["approved"], true);
    assert_eq!(body["summary"]["done"], 1);
    assert_eq!(body["summary"]["in_progress"], 1);
    assert_eq!(body["summary"]["pending"], 1);
    assert_eq!(body["summary"]["current_step"], "Wire desktop UI");
    assert_eq!(body["steps"].as_array().unwrap().len(), 3);

    let (status, body) = s.ask("local_session_workspace", &[&session_id], None);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["workspaces"][0]["access"], "write");
    assert_eq!(body["workspaces"][0]["project"]["name"], "shop");
    assert!(
        body["activity"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["source"] == "Saved plan" && a["access"] == "write"),
        "{body}"
    );

    let (status, body) = s.ask("local_sessions_summary", &[], None);
    assert_eq!(status, 200, "{body}");
    let sum = body["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["session"] == session_id)
        .expect("session summary present");
    assert_eq!(sum["plan"]["done"], 1);
    assert_eq!(sum["writing_projects"][0]["name"], "shop");

    // local_plans lists the session's saved plan with its tool, and a plan a person wrote.
    let shop = p;
    let (status, body) = s.ask(
        "local_project_file_create",
        &[shop],
        Some(json!({
            "path": "plans/rollout.md",
            "content": "# Stripe webhook retries\n\n- [x] Verify the signature\n- [ ] Add a queue\n",
        })),
    );
    assert_eq!(status, 200, "{body}");
    let (status, body) = s.ask(
        "local_project_file_create",
        &[shop],
        Some(json!({"path": "notes/not-a-plan.md", "content": "- [ ] milk\n"})),
    );
    assert_eq!(status, 200, "{body}");
    let (status, body) = s.ask("local_plans", &[], None);
    assert_eq!(status, 200, "{body}");
    let plans = body["plans"].as_array().unwrap();
    assert!(
        plans.iter().all(|p| p["path"] != "notes/not-a-plan.md"),
        "{body}"
    );
    let saved = plans
        .iter()
        .find(|p| p["session"] == session_id)
        .expect("the session's saved plan");
    assert_eq!(saved["project"]["name"], "shop");
    assert_eq!(saved["visibility"], "personal");
    assert_eq!(saved["approved"], true);
    assert_eq!(saved["summary"]["done"], 1);
    assert_eq!(saved["summary"]["current_step"], "Wire desktop UI");
    assert_eq!(saved["agents"].as_array().unwrap().len(), 1, "{body}");
    let written = plans
        .iter()
        .find(|p| p["path"] == "plans/rollout.md")
        .expect("the plan a person wrote");
    assert_eq!(written["title"], "Stripe webhook retries");
    assert_eq!(written["visibility"], "team");
    assert_eq!(written["summary"]["done"], 1);
    assert_eq!(written["summary"]["pending"], 1);
    assert!(written.get("session").is_none(), "{body}");
    assert_eq!(written["agents"], json!([]));
}

#[test]
fn move_plan_between_projects_and_delete_project() {
    let s = Setup::new();
    let src = s.project.as_str();
    let dst = s
        .local
        .try_with(|st, _| st.create_project(&new_id(), "backend", "backend").unwrap())
        .unwrap();

    let (status, created) = s.ask(
        "local_project_file_create",
        &[src],
        Some(json!({
            "path": "personal/plans/2026-12-15-retries.md",
            "content": "# Retries\n\n## Plan\n- [ ] Add backoff\n"
        })),
    );
    assert_eq!(status, 200, "{created}");
    let file_id = created["id"].as_str().unwrap().to_owned();

    // Move the plan into `backend`.
    let (status, moved) = s.ask(
        "local_project_file_move",
        &[src, &file_id],
        Some(json!({"target_project": dst.id})),
    );
    assert_eq!(status, 200, "{moved}");
    assert_eq!(moved["path"], "personal/plans/2026-12-15-retries.md");
    let moved_id = moved["id"].as_str().unwrap().to_owned();

    // Content exists in destination and is gone from source.
    let (status, dst_content) = s.ask("local_project_file_content", &[&dst.id, &moved_id], None);
    assert_eq!(status, 200, "{dst_content}");
    assert!(
        dst_content["text"]
            .as_str()
            .unwrap()
            .contains("Add backoff")
    );

    let (status, src_files) = s.ask("local_project_files", &[src], None);
    assert_eq!(status, 200, "{src_files}");
    assert!(
        !src_files["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["path"] == "personal/plans/2026-12-15-retries.md")
    );

    // Delete destination project and verify it is removed cleanly.
    let (status, deleted) = s.ask("local_project_delete", &[&dst.id], None);
    assert_eq!(status, 200, "{deleted}");
    assert_eq!(deleted["project"]["name"], "backend");
    let (status, all) = s.ask("local_projects", &[], None);
    assert_eq!(status, 200, "{all}");
    assert!(
        !all["projects"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["project"]["id"] == dst.id)
    );
}

#[test]
fn prompt_referenced_plan_links_to_session_and_enriches_board_title() {
    use local_core::local::LocalApi as _;

    let s = Setup::new();
    let (status, created) = s.ask(
        "local_project_file_create",
        &[s.project.as_str()],
        Some(json!({
            "path": "personal/plans/continue-fence-saved.md",
            "content": "# Build plan: fence and one-click continue\n\n## Plan\n- [x] Verify sandbox\n- [ ] Wire one-click continue\n"
        })),
    );
    assert_eq!(status, 200, "{created}");

    let plan_full = s
        .folders
        .projects()
        .join("shop/personal/plans/continue-fence-saved.md");
    let prompt_text = format!(
        "Read and implement the plan at {}. Work through each unchecked step and mark steps [x] in that plan file as you finish them.",
        plan_full.display()
    );
    let mut ev = store::Event {
        root_key: "path:/work/shop".into(),
        repository_name: "shop".into(),
        agent: Word(Agent::Codex),
        external_id: "codex-plan-1".into(),
        parent_id: None,
        event: Word(HookEvent::Start),
        reason: None,
        attended: None,
        at: T0.0 + 1000,
        seq: 1,
        paths: vec![],
        tool_digests: vec![],
        title: None,
        repeat_key: None,
        ran_shell: false,
        carries_context: true,
        takes_waiting: true,
        transcript_path: None,
        prompt: None,
        folder: Some("/work/shop".into()),
        limit_resets_at: None,
        tool: None,
    };
    let codex_session = s
        .local
        .try_with(|st, now| {
            let id = st.apply_event(&ev, now).unwrap().session.unwrap().id;
            ev.event = Word(HookEvent::Prompt);
            ev.seq = 2;
            ev.at = T0.0 + 1100;
            ev.prompt = Some(prompt_text);
            st.apply_event(&ev, now).unwrap();
            id
        })
        .unwrap();

    let (status, plan) = s.ask("local_session_plan", &[&codex_session], None);
    assert_eq!(status, 200, "{plan}");
    assert_eq!(plan["file_path"], "personal/plans/continue-fence-saved.md");
    assert_eq!(plan["summary"]["done"], 1);
    assert_eq!(plan["summary"]["pending"], 1);
    assert_eq!(plan["steps"].as_array().unwrap().len(), 2);

    let (status, summary) = s.ask("local_sessions_summary", &[], None);
    assert_eq!(status, 200, "{summary}");
    let row = summary["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["session"] == codex_session)
        .expect("codex session appears in summary with plan progress");
    assert_eq!(row["plan"]["done"], 1);
    assert_eq!(row["plan"]["pending"], 1);

    let board_path = format!("/v0/teams/local/repositories/{}/board", s.repository);
    let board_ans = s
        .local
        .answer(&ApiCall {
            method: api::routes::Method::Get,
            path: &board_path,
            body: None,
            surface: Surface::App,
        })
        .expect("board answers");
    assert_eq!(board_ans.status, 200, "{board_ans:?}");
    let codex_view = board_ans.body["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["id"] == codex_session)
        .expect("codex session on board");
    assert_eq!(
        codex_view["title"],
        "Build plan: fence and one-click continue"
    );
}

/// A person puts a card aside and brings it back; the sessions summary lists what is aside, and
/// a card that can't be put aside, or an agent, is refused.
#[test]
fn cards_are_put_aside_and_brought_back() {
    let s = Setup::new();
    let aside = |card: &str, subject: &str| {
        Some(json!({"card": card, "subject": subject, "mark": "session:waiting:1"}))
    };
    let (status, body) = s.ask("local_card_aside", &[], aside("your_turn", "sess-1"));
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["asides"][0]["card"], "your_turn");
    assert_eq!(body["asides"][0]["subject"], "sess-1");
    assert_eq!(body["asides"][0]["mark"], "session:waiting:1");
    assert_eq!(body["asides"][0]["at"], T0.0);
    assert!(body["asides"][0].get("until").is_none(), "{body}");

    let (status, body) = s.ask(
        "local_card_aside",
        &[],
        Some(json!({"card": "share_offer", "subject": s.project, "mark": "project:t1", "until": T0.0 + 60_000})),
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["asides"].as_array().unwrap().len(), 2);

    let (status, summary) = s.ask("local_sessions_summary", &[], None);
    assert_eq!(status, 200, "{summary}");
    let asides = summary["asides"].as_array().unwrap();
    assert_eq!(asides.len(), 2, "{summary}");
    assert!(
        asides
            .iter()
            .any(|a| a["card"] == "share_offer" && a["until"] == T0.0 + 60_000)
    );

    // A stopped session of one's own stays until it is answered.
    let (status, body) = s.ask("local_card_aside", &[], aside("stopped", "sess-2"));
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["error"]["code"], "bad_input");
    // Only a person.
    let (status, body) = s.ask_as(
        Surface::Agent,
        "local_card_aside",
        &[],
        aside("your_turn", "sess-3"),
    );
    assert_eq!(status, 403, "{body}");

    let back = Some(json!({"card": "your_turn", "subject": "sess-1"}));
    let (status, body) = s.ask("local_card_back", &[], back.clone());
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["asides"].as_array().unwrap().len(), 1);
    assert_eq!(body["asides"][0]["card"], "share_offer");
    // Bringing back what is not aside changes nothing.
    let (status, body) = s.ask("local_card_back", &[], back);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["asides"].as_array().unwrap().len(), 1);
}

fn git(dir: &std::path::Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", dir)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .output()
        .expect("git runs");
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

/// The files a session of this machine's repository edited are served with its workspace; once
/// a checkpoint is saved, each one it lists has its lines added and removed, and the others it
/// holds follow.
#[test]
fn a_sessions_changed_files_carry_the_line_counts_of_its_checkpoint() {
    let s = Setup::new();
    let session = s
        .local
        .try_with(|st, now| st.open_sessions(&s.repository, now).unwrap()[0].id.clone())
        .unwrap();
    let edit = store::Event {
        root_key: "path:/work/shop".into(),
        repository_name: "shop".into(),
        agent: Word(Agent::ClaudeCode),
        external_id: "c1".into(),
        parent_id: None,
        event: Word(HookEvent::AfterTools),
        reason: None,
        attended: None,
        at: T0.0 + 10,
        seq: 2,
        paths: vec!["src/login.rs".into(), "docs/a note.md".into()],
        tool_digests: Vec::new(),
        title: None,
        repeat_key: None,
        ran_shell: false,
        carries_context: true,
        takes_waiting: true,
        transcript_path: None,
        prompt: None,
        folder: Some("/work/shop".into()),
        limit_resets_at: None,
        tool: None,
    };
    s.local.with(|st, now| st.apply_event(&edit, now)).unwrap();

    // No checkpoint (no git here): the edited files, without counts.
    let (status, body) = s.ask("local_session_workspace", &[&session], None);
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body["changed"],
        json!([
            {"path": "docs/a note.md", "at": T0.0 + 10},
            {"path": "src/login.rs", "at": T0.0 + 10}
        ])
    );
    assert!(body.get("counted_at").is_none(), "{body}");

    // A checkpoint of a real repository.
    let work = s.folders.data().join("work");
    std::fs::create_dir_all(work.join("src")).unwrap();
    git(&work, &["init", "-q", "-b", "main"]);
    std::fs::write(work.join("src/login.rs"), "fn login() {}\n").unwrap();
    git(&work, &["add", "-A"]);
    git(&work, &["commit", "-q", "-m", "first"]);
    std::fs::write(work.join("src/login.rs"), "fn login() { 1 }\nfn out() {}\n").unwrap();
    std::fs::create_dir_all(work.join("docs")).unwrap();
    std::fs::write(work.join("docs/a note.md"), "a\n").unwrap();
    std::fs::write(work.join("logo.png"), [0u8, 1, 2, 0, 3]).unwrap();
    checkpoint::Shelf::new(s.folders.checkpoints())
        .take(checkpoint::Take {
            session: &session,
            agent: Agent::ClaudeCode,
            item: None,
            mode: rules::checkpoint::CheckpointMode::Code,
            now: T0,
            folder: &work,
            transcript_path: None,
            hook_prompts: vec![],
            redactor: &checkpoint::redact::Redactor::new(),
            plan: None,
        })
        .unwrap();
    let (status, body) = s.ask("local_session_workspace", &[&session], None);
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body["changed"],
        json!([
            {"path": "docs/a note.md", "at": T0.0 + 10, "added": 1, "removed": 0},
            {"path": "src/login.rs", "at": T0.0 + 10, "added": 2, "removed": 1},
            {"path": "logo.png"}
        ])
    );
    assert_eq!(body["counted_at"], T0.0);
}

/// A join to another team is refused in plain words, the same team again answers as the first
/// time, and a share the team refused is said on the repository and on the project until the
/// next share.
#[test]
fn a_join_to_another_team_is_refused_and_a_refused_share_is_said() {
    let s = Setup::new();
    let (status, body) = s.ask(
        "local_repository_join",
        &[&s.repository],
        Some(json!({"team": "t1", "share_project": true})),
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["repository"]["home"], "joining");
    assert!(body.get("refused").is_none(), "{body}");
    let (status, again) = s.ask(
        "local_repository_join",
        &[&s.repository],
        Some(json!({"team": "t1", "share_project": true})),
    );
    assert_eq!(status, 200, "{again}");
    assert_eq!(again["repository"]["home"], "joining");
    let (status, other) = s.ask(
        "local_repository_join",
        &[&s.repository],
        Some(json!({"team": "t2", "share_project": true})),
    );
    assert_eq!(status, 409, "{other}");
    assert_eq!(other["error"]["code"], "wrong_state");
    assert!(
        other["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("This repository is joining another team."),
        "{other}"
    );

    // The team refuses the project's share.
    s.local
        .try_with(|st, _| {
            st.project_share_refused(
                &s.project,
                &rules::Refusal::with_message(
                    rules::Code::NameTaken,
                    "Another project of this team has that name.",
                ),
            )
            .unwrap()
        })
        .unwrap();
    let (status, body) = s.ask("local_projects", &[], None);
    assert_eq!(status, 200, "{body}");
    let p = &body["projects"][0];
    assert_eq!(p["home"], "machine");
    assert_eq!(
        p["share_refused"]["message"],
        "Another project of this team has that name."
    );
    // The repository's join still waits; its row says why the project wasn't shared.
    let (status, list) = s.ask("local_repositories", &[], None);
    assert_eq!(status, 200, "{list}");
    assert_eq!(list["repositories"][0]["repository"]["home"], "joining");
    assert_eq!(
        list["repositories"][0]["refused"]["message"],
        "Another project of this team has that name."
    );
    s.local.with(|st, now| {
        let join = st
            .pending(&s.repository, 10, now)
            .unwrap()
            .into_iter()
            .find(|r| r.kind == store::OutboxKind::Join)
            .unwrap();
        let answer = serde_json::to_string(&api::ErrorBody::from_refusal(
            &rules::Refusal::with_message(rules::Code::NotAllowed, "Only an owner adds it."),
            None,
        ))
        .unwrap();
        st.settle(
            join.seq,
            rules::repository::UploadState::Refused,
            Some(&answer),
            now,
        )
        .unwrap();
    });
    let (_, list) = s.ask("local_repositories", &[], None);
    assert_eq!(list["repositories"][0]["repository"]["home"], "machine");
    assert_eq!(
        list["repositories"][0]["refused"]["message"],
        "Only an owner adds it."
    );
    let (_, body) = s.ask("local_projects", &[], None);
    assert_eq!(
        body["projects"][0]["repository_details"][0]["refused"]["message"],
        "Only an owner adds it."
    );
    // A new share starts afresh.
    let (status, body) = s.ask(
        "local_repository_join",
        &[&s.repository],
        Some(json!({"team": "t1", "share_project": true})),
    );
    assert_eq!(status, 200, "{body}");
    assert!(body.get("refused").is_none(), "{body}");
    let (_, body) = s.ask("local_projects", &[], None);
    assert!(body["projects"][0].get("share_refused").is_none(), "{body}");
}

/// A project of this machine whose repository is in a team is offered to that team while a file is
/// in it. With none there is nothing to share, so nothing is offered; the next file brings the
/// offer back.
#[test]
fn a_project_with_no_files_is_not_offered_to_the_team() {
    let s = Setup::new();
    let p = s.project.as_str();
    let (status, body) = s.ask(
        "local_repository_join",
        &[&s.repository],
        Some(json!({"team": "t1", "share_project": false})),
    );
    assert_eq!(status, 200, "{body}");
    let offered = || {
        let (status, body) = s.ask("local_projects", &[], None);
        assert_eq!(status, 200, "{body}");
        let view = &body["projects"][0];
        assert_eq!(view["home"], "machine", "{body}");
        (
            view["counts"]["files"].as_i64().unwrap(),
            view.get("share_to").map(|t| t["id"].clone()),
        )
    };
    assert_eq!(offered(), (1, Some("t1".into())));

    let (_, list) = s.ask("local_project_files", &[p], None);
    let seen = list["files"][0]["seen"].clone();
    let (status, body) = s.ask(
        "local_project_files_delete",
        &[p],
        Some(json!({"files": [{"file": s.file_id(), "seen": seen}]})),
    );
    assert_eq!(status, 200, "{body}");
    assert!(body["results"][0]["error"].is_null(), "{body}");
    assert_eq!(offered(), (0, None));

    let (status, body) = s.ask(
        "local_project_file_create",
        &[p],
        Some(json!({"path": "plans/next.md", "content": "next"})),
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(offered(), (1, Some("t1".into())));
}

/// Several files deleted from the app at once (`local_project_files_delete`): each is removed
/// from the folder and its delete recorded for the core to send; a file edited on disk since
/// the person saw it stays, and says why; asking again deletes nothing twice.
#[test]
fn files_deleted_from_the_app_go_from_the_folder_and_an_edit_not_seen_stays() {
    let s = Setup::new();
    let p = s.project.as_str();
    let folder = s
        .local
        .try_with(|st, _| local_core::files::folder_of(&s.folders, &st.project(p).unwrap()))
        .unwrap();
    for (path, text) in [("plans/a.md", "a"), ("plans/b.md", "b")] {
        s.local
            .try_with(|st, now| {
                local_core::files::write_text(
                    st,
                    &s.folders,
                    p,
                    path,
                    text,
                    None,
                    rules::project_file::VersionSource::Folder,
                    None,
                    now,
                )
                .unwrap()
            })
            .unwrap();
    }
    let (status, list) = s.ask("local_project_files", &[p], None);
    assert_eq!(status, 200, "{list}");
    let seen = |path: &str| {
        list["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["path"] == path)
            .map(|f| (f["id"].clone(), f["seen"].clone()))
            .unwrap()
    };
    let (a, a_seen) = seen("plans/a.md");
    let (b, b_seen) = seen("plans/b.md");
    // b.md is edited in an editor after the list was read, before any scan.
    std::fs::write(folder.join("plans/b.md"), "b, edited").unwrap();
    let body = json!({"files": [{"file": a, "seen": a_seen}, {"file": b, "seen": b_seen}]});

    let (status, answer) = s.ask("local_project_files_delete", &[p], Some(body.clone()));
    assert_eq!(status, 200, "{answer}");
    let results = answer["results"].as_array().unwrap();
    assert_eq!(results[0]["id"], a);
    assert_eq!(results[0]["file"]["path"], "plans/a.md");
    assert!(results[0]["error"].is_null(), "{answer}");
    assert_eq!(results[1]["id"], b);
    assert!(results[1]["file"].is_null(), "{answer}");
    assert_eq!(results[1]["error"]["error"]["code"], "stale");
    assert_eq!(
        results[1]["error"]["error"]["message"],
        local_core::files::local::STALE_DELETE
    );
    assert!(!folder.join("plans/a.md").exists());
    assert_eq!(
        std::fs::read_to_string(folder.join("plans/b.md")).unwrap(),
        "b, edited",
        "the edit nobody saw stays"
    );
    let row = s
        .local
        .try_with(|st, _| st.file_at(p, "plans/a.md").unwrap().unwrap())
        .unwrap();
    assert!(!row.on_disk);
    let versions = s
        .local
        .try_with(|st, _| st.versions(&row.id).unwrap())
        .unwrap();
    assert_eq!(
        versions[0].kind,
        rules::project_file::VersionKind::Delete,
        "recorded as a person's delete"
    );

    // Again, after no answer: a.md is gone already and answers the same; b.md still stays.
    let (status, again) = s.ask("local_project_files_delete", &[p], Some(body));
    assert_eq!(status, 200, "{again}");
    assert!(again["results"][0]["error"].is_null(), "{again}");
    assert_eq!(again["results"][1]["error"]["error"]["code"], "stale");
    let versions_again = s
        .local
        .try_with(|st, _| st.versions(&row.id).unwrap())
        .unwrap();
    assert_eq!(
        versions_again.len(),
        versions.len(),
        "nothing recorded twice"
    );

    // The whole request is refused: an agent, a file named twice, no file.
    let one = json!({"files": [{"file": b, "seen": b_seen}]});
    let (status, refused) = s.ask_as(
        Surface::Agent,
        "local_project_files_delete",
        &[p],
        Some(one),
    );
    assert_eq!(status, 403, "{refused}");
    let twice = json!({"files": [{"file": b, "seen": b_seen}, {"file": b, "seen": b_seen}]});
    let (status, refused) = s.ask("local_project_files_delete", &[p], Some(twice));
    assert_eq!(status, 400, "{refused}");
    let (status, refused) = s.ask(
        "local_project_files_delete",
        &[p],
        Some(json!({"files": []})),
    );
    assert_eq!(status, 400, "{refused}");
    assert!(folder.join("plans/b.md").exists());
}

/// A repository the team knows by another id than this machine's: the project view and the
/// repositories list still name it by this machine's id, and also carry the team's, which a
/// link to the web uses.
#[test]
fn a_team_repository_carries_the_teams_id_beside_this_machines() {
    let s = Setup::new();
    let (status, body) = s.ask("local_projects", &[], None);
    assert_eq!(status, 200, "{body}");
    assert!(
        body["projects"][0]["repository_details"][0]
            .get("team_repository")
            .is_none(),
        "{body}"
    );
    s.local.with(|st, now| {
        let seq = st.start_join(&s.repository, "t1", &[], now).unwrap();
        st.join_answered(
            seq,
            &api::requests::JoinAnswer {
                server_time: now.into(),
                repository: api::RepositoryId::new("team-shop"),
                items: vec![],
                skipped: vec![],
            },
            now,
        )
        .unwrap();
    });
    let (status, body) = s.ask("local_projects", &[], None);
    assert_eq!(status, 200, "{body}");
    let detail = &body["projects"][0]["repository_details"][0];
    assert_eq!(detail["id"], s.repository.as_str(), "{body}");
    assert_eq!(detail["team_repository"], "team-shop", "{body}");
    let (status, list) = s.ask("local_repositories", &[], None);
    assert_eq!(status, 200, "{list}");
    let r = &list["repositories"][0];
    assert_eq!(r["repository"]["id"], s.repository.as_str(), "{list}");
    assert_eq!(r["team_repository"], "team-shop", "{list}");
}

/// The plan a session shows is the one it wrote, also when it reads another one after that: who
/// works on a plan reads those it waits for. Without one it wrote it is the one it read last, and
/// a plan rondun named to it at its start comes last.
#[test]
fn the_plan_a_session_wrote_comes_before_one_it_read_and_one_it_was_told_of() {
    let s = Setup::new();
    let session = s
        .local
        .with(|st, now| st.open_sessions(&s.repository, now))
        .unwrap()[0]
        .id
        .clone();
    for name in ["told", "read", "written"] {
        let (status, body) = s.ask(
            "local_project_file_create",
            &[&s.project],
            Some(json!({"path": format!("plans/{name}.md"), "content": "- [ ] a step\n"})),
        );
        assert_eq!(status, 200, "{body}");
    }
    let shown = || {
        let (status, plan) = s.ask("local_session_plan", &[&session], None);
        assert_eq!(status, 200, "{plan}");
        plan["file_path"].clone()
    };
    let opened = |name: &str, access: &str, source: &str, after: i64| {
        s.local.with(|st, now| {
            let path = format!("plans/{name}.md");
            st.record_session_access(
                &session,
                &s.project,
                &path,
                access,
                source,
                Millis(now.0 + after),
            )
            .unwrap();
        });
    };
    opened("told", "read", store::BRIEFING, 4);
    assert_eq!(shown(), "plans/told.md");
    opened("read", "read", "MCP read", 1);
    assert_eq!(shown(), "plans/read.md");
    opened("written", "write", "MCP write", 2);
    assert_eq!(shown(), "plans/written.md");
    opened("read", "read", "MCP read", 3);
    assert_eq!(shown(), "plans/written.md");
}
