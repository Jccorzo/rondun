//! Every screen as the app reaches it: testkit's fake core answers the model's requests, and
//! the model gives the props. Shared by the screen tests and the `screens` example.
#![allow(dead_code)]

use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use desktop_model::app::{Ask, Section};
use desktop_model::clock::Offset;
use desktop_model::props::{Action, ScreenProps, ShellProps};
use desktop_model::{AppModel, Msg, Out};
use rules::Millis;
use rules::session::{Agent, PauseReason};
use rules::setup::ConnectionWord;
use rules::words::SessionWord;
use testkit::core::{ApplyFailure, FakeCore, REPO, STOPPED};

mod plans;
pub use plans::*;

pub const TAKEOVER: &str = "7a4e0000-0000-4000-8000-0000000000d1";

/// A model and the fake core it talks to, without a socket.
pub struct Scene {
    pub core: Arc<FakeCore>,
    /// The core's project files routes, which testkit's fake core doesn't answer.
    pub files: Arc<Mutex<FakeFiles>>,
    pub model: AppModel,
    pub now: Millis,
    /// What `rondun account --json` answers.
    pub account: api::local::AccountAnswer,
    /// Drawn in a wide window, where the selected session shows beside the list.
    pub wide: bool,
    /// The size of its window, where it is neither of the two.
    pub window: Option<(f32, f32)>,
    /// How many terminals were opened.
    pub terminals: usize,
}

/// Who had a hand in a plan of the fake core, which knows only the file.
#[derive(Clone)]
pub struct Hands {
    pub plan: String,
    /// The tools that wrote it, the first one first.
    pub tools: Vec<String>,
    pub session: Option<String>,
}

/// This computer's projects and their files, as the core's socket routes answer them.
#[derive(Default)]
pub struct FakeFiles {
    pub projects: Vec<Value>,
    /// Each project's files, by project id.
    pub lists: Vec<(String, Vec<Value>)>,
    /// Optional override for `GET /v0/local/repositories`.
    pub repositories: Option<Vec<Value>>,
    /// Optional override for `POST /v0/local/continue/start` `(status, body)`.
    pub continue_start: Option<(u16, Value)>,
    /// What `GET /v0/local/plans` lists. Without any, the fake core lists its own.
    pub plans: Vec<Value>,
    /// Whose work the fake core's own plans are.
    pub hands: Vec<Hands>,
    /// More sessions that work, beside those of the fake core's board: the last digit of the
    /// id, the tool and what it works on.
    pub more_sessions: Vec<(&'static str, &'static str, &'static str)>,
    /// Sessions on the boards that are a teammate's: `(session, the person's name)`.
    pub people: Vec<(String, String)>,
    /// Items on the boards the person may not take over (the server refuses `take_over`).
    pub no_take_over: Vec<String>,
    /// The cards put aside, as the core keeps them.
    pub asides: Vec<Value>,
    /// This machine's links between sessions and what the core asks about; `None`: a core that
    /// doesn't know links.
    pub links: Option<Value>,
    /// The sessions the picker offers.
    pub link_choices: Option<Value>,
    /// Optional override for `POST /v0/local/links` `(status, body)`.
    pub link_decision: Option<(u16, Value)>,
    /// The repository files a session changed, as the workspace answer lists them, and when
    /// the checkpoint their counts come from was saved.
    pub changed: Vec<Value>,
    pub counted_at: Option<i64>,
    /// Sessions on the boards whose usage limit resets at a time: `(session, time)`.
    pub limit_resets: Vec<(String, i64)>,
    /// Where new repositories go, as `GET /v0/local/settings` answers it.
    pub new_repositories: Option<&'static str>,
    /// Whether the core asks where stopped work went on; `None`: one without the setting.
    pub link_questions: Option<&'static str>,
    /// What `PUT /v0/local/settings` answers, `(status, body)`.
    pub settings_change: Option<(u16, Value)>,
    /// What Get, Free and Cancel of a file answer, `(status, body)`.
    pub presence: Option<(u16, Value)>,
    /// What `GET /v0/local/transfers` lists.
    pub transfers: Vec<Value>,
    /// What `POST /v0/local/repositories/join-all` answers.
    pub join_all: Option<Value>,
    /// What the team server answers `GET /v0/teams/{team}/members` with, through the core.
    pub members: Option<Value>,
    /// What it answers an invitation write with, `(status, body)`; the list after it is
    /// `members_after` when set.
    pub invitation_write: Option<(u16, Value)>,
    pub members_after: Option<Value>,
}

/// The project folder's path in the scenes.
pub const FOLDER: &str = "/Users/ana/rondun/projects/shop";
pub const PROJECT: &str = "9a0e0000-0000-4000-8000-000000000001";

/// Project `shop` of `REPO`, as the core shows it: the contract's example for `state` (`ok`,
/// `missing`, `many_missing`), with nothing waiting.
pub fn project(state: &str) -> Value {
    let mut p = testkit::example(&format!("local.project.{state}"));
    p.as_object_mut().unwrap().remove("server_time");
    p["folder"] = FOLDER.into();
    p["counts"] = json!({"files": 14, "pending": 0, "held_back": 0, "conflicts": 0, "refused": 0, "incoming": 0});
    p["repositories"] = json!([{"id": REPO, "name": "shop", "home": "team"}]);
    p["repository_details"] = json!([{
        "id": REPO,
        "name": "shop",
        "home": "team",
        "is_git": true,
        "remote": "github.com/acme/shop",
        "checkouts": ["/Users/ana/Code/shop", "/Users/ana/Code/shop/wt/checkout"],
        "cloud_agents": ["claude-code", "codex"]
    }]);
    p
}

/// One file of `shop`.
pub fn file(i: usize, path: &str, word: &str, minutes_ago: i64) -> Value {
    let mut f = testkit::example("local.project_files")["files"][0].clone();
    f["id"] = format!("f11e0000-0000-4000-8000-{i:012}").into();
    f["path"] = path.into();
    f["word"] = word.into();
    f["visibility"] = if path.starts_with("personal/") {
        "personal"
    } else {
        "team"
    }
    .into();
    f["size"] = (800 + 911 * i as i64).into();
    f["changed_at"] = (api::examples::NOW.0 - minutes_ago * 60_000).into();
    f
}

/// The stopped work's saved plan, named by the core's rule: the title of the item its session
/// holds, and the day the session started (today: it started two hours ago).
pub fn stopped_plan() -> String {
    let board = FakeCore::demo(api::examples::NOW).board();
    let item = board
        .sessions
        .iter()
        .find(|v| v.id.as_str() == STOPPED)
        .and_then(|v| v.item.clone())
        .expect("the stopped session holds an item");
    let item = board
        .items
        .iter()
        .find(|i| i.id == item)
        .expect("the stopped session's item");
    let day = &rules::project_file::utc_minute(Millis(api::examples::NOW.0))[..10];
    rules::project_file::plan_path(
        day,
        &rules::project_file::item_plan_name(item.number, &item.title),
    )
}

/// The name of the machine in the scenes, as the core's board gives it.
pub fn machine_name() -> String {
    let board = FakeCore::demo(api::examples::NOW).board();
    board
        .sessions
        .iter()
        .find(|v| v.id.as_str() == STOPPED)
        .expect("the stopped session")
        .machine
        .name
        .clone()
}

/// Seven ordinary files, up to date. The fifth is the stopped work's plan.
pub fn synced_files() -> Vec<Value> {
    [
        "notes/rollout.md".to_owned(),
        "notes/ideas.md".to_owned(),
        "scripts/deploy.sh".to_owned(),
        "design/logo.md".to_owned(),
        stopped_plan(),
        "personal/todo.md".to_owned(),
        "README.md".to_owned(),
    ]
    .iter()
    .enumerate()
    .map(|(i, p)| file(i, p, "synced", 7 * i as i64 + 3))
    .collect()
}

/// Project `shop` living on this machine only: the contract's example, whose actions are a
/// machine project's (no follow switch), with nothing waiting and no offer to share.
pub fn machine_project() -> Value {
    let mut p = testkit::example("local.project.share_offer");
    p.as_object_mut().unwrap().remove("server_time");
    p["folder"] = FOLDER.into();
    p["counts"] = json!({"files": 14, "pending": 0, "held_back": 0, "conflicts": 0, "refused": 0, "incoming": 0});
    p["repositories"] = json!([{"id": REPO, "name": "shop", "home": "machine"}]);
    p["share_to"] = Value::Null;
    p
}

impl FakeFiles {
    fn answer(
        &mut self,
        method: api::Method,
        path: &str,
        body: Option<&Value>,
    ) -> Option<(u16, Value)> {
        let now = api::examples::NOW.0;
        // A team's people, and the writes of the People screen.
        if let Some(rest) = path.strip_prefix("/v0/teams/")
            && rest.ends_with("/members")
            && let Some(m) = &self.members
        {
            return Some((200, m.clone()));
        }
        if method == api::Method::Post
            && (path.ends_with("/invitations")
                || path.ends_with("/resend")
                || path.ends_with("/revoke"))
            && let Some(answer) = self.invitation_write.clone()
        {
            if let Some(after) = self.members_after.take() {
                self.members = Some(after);
            }
            return Some(answer);
        }
        if method == api::Method::Get
            && path == "/v0/local/repositories"
            && let Some(repos) = &self.repositories
        {
            return Some((200, json!({"server_time": now, "repositories": repos})));
        }
        if method == api::Method::Get
            && let Some(repos) = &self.repositories
            && let Some(rest) = path.strip_prefix("/v0/teams/")
            && let [_, "repositories", id, "settings"] = rest.split('/').collect::<Vec<_>>()[..]
            && let Some(r) = repos.iter().find(|r| r["repository"]["id"] == id)
        {
            let mut policy = testkit::example("settings");
            policy["view"]["repository"] = r["repository"].clone();
            return Some((200, policy));
        }
        // A repository of the list that the fake core has no board for: an empty board.
        if method == api::Method::Get
            && let Some(repos) = &self.repositories
            && let Some(rest) = path.strip_prefix("/v0/teams/")
            && let [_, "repositories", id, "board"] = rest.split('/').collect::<Vec<_>>()[..]
            && id != REPO
            && let Some(r) = repos.iter().find(|r| r["repository"]["id"] == id)
        {
            let mut b = testkit::example("board");
            for list in ["items", "notes", "questions", "sessions"] {
                b[list] = json!([]);
            }
            b["repository"] = r["repository"].clone();
            return Some((200, b));
        }
        // The team server's deleted files of a project, through the core.
        if method == api::Method::Get
            && let Some(rest) = path.strip_prefix("/v0/teams/")
            && let Some((head, _)) = rest.split_once("/files?deleted=true")
            && let [_, "projects", project] = head.split('/').collect::<Vec<_>>()[..]
        {
            let mut l = testkit::example("project_files");
            l["project"]["id"] = project.into();
            l["project"]["actions"] = json!([{"action": "empty_deleted", "allowed": true}]);
            let one = testkit::example("project_file.deleted");
            l["files"] = ["design/old-logo.png", "notes/draft.md"]
                .iter()
                .enumerate()
                .map(|(i, path)| {
                    let mut f = one.clone();
                    f.as_object_mut().unwrap().remove("server_time");
                    f["id"] = format!("de1e0000-0000-4000-8000-00000000000{i}").into();
                    f["path"] = (*path).into();
                    f
                })
                .collect();
            l["more"] = false.into();
            return Some((200, l));
        }
        // A file of a project as the team server has it, with its versions.
        if method == api::Method::Get
            && let Some(rest) = path.strip_prefix("/v0/teams/")
            && let [_, "projects", _, "files", file, "versions"] =
                rest.split('/').collect::<Vec<_>>()[..]
        {
            let mut v = testkit::example("project_file_versions");
            v["file"]["id"] = file.into();
            return Some((200, v));
        }
        if method == api::Method::Get && path == "/v0/local/stops" {
            return Some((200, json!({"server_time": now, "stops": []})));
        }
        if method == api::Method::Get && path == "/v0/local/settings" {
            let mut settings = json!({
                "version": 1,
                "continue_with": "ask",
                "team_features": "off",
                "share_counts": "off",
                "pilot_phase": "none"
            });
            if let Some(n) = self.new_repositories {
                settings["new_repositories"] = n.into();
            }
            if let Some(q) = self.link_questions {
                settings["link_questions"] = q.into();
            }
            return Some((200, settings));
        }
        if method == api::Method::Put
            && path == "/v0/local/settings"
            && let Some(answer) = &self.settings_change
        {
            return Some(answer.clone());
        }
        if method == api::Method::Post
            && path == "/v0/local/repositories/join-all"
            && let Some(answer) = &self.join_all
        {
            return Some((200, answer.clone()));
        }
        if method == api::Method::Post && path == "/v0/local/continue/start" {
            if let Some(ans) = &self.continue_start {
                return Some(ans.clone());
            }
            return Some((
                200,
                json!({
                    "launch": "launch-demo-1",
                    "script": "/Users/ana/code/shop.continue-5e55-1/.rondun/handoff/start.sh",
                    "folder": "/Users/ana/code/shop.continue-5e55-1"
                }),
            ));
        }
        if method == api::Method::Get && path == "/v0/local/plans" && !self.plans.is_empty() {
            return Some((200, json!({"server_time": now, "plans": self.plans})));
        }
        if method == api::Method::Post
            && let Some(which) = path.strip_prefix("/v0/local/cards/")
        {
            let b = body.cloned().unwrap_or_default();
            self.asides
                .retain(|a| !(a["card"] == b["card"] && a["subject"] == b["subject"]));
            if which == "aside" {
                let mut a = b.clone();
                a["at"] = now.into();
                self.asides.push(a);
            }
            return Some((200, json!({"server_time": now, "asides": self.asides})));
        }
        if method == api::Method::Post
            && path == "/v0/local/links"
            && let (Some(links), Some(d)) = (&mut self.links, body)
        {
            if self.link_decision.is_some() {
                return self.link_decision.clone();
            }
            decide_link(links, self.link_choices.as_ref(), d);
            let mut view = links.clone();
            view["server_time"] = now.into();
            return Some((200, view));
        }
        if method == api::Method::Get
            && path.starts_with("/v0/local/sessions/")
            && path.ends_with("/links")
            && let Some(choices) = &self.link_choices
        {
            return Some((200, choices.clone()));
        }
        if method == api::Method::Get && path == "/v0/local/sessions/summary" {
            return Some((
                200,
                json!({
                    "links": self.links,
                    "server_time": now,
                    "asides": self.asides,
                    "sessions": [{
                        "session": STOPPED,
                        "plan": {
                            "done": 3,
                            "in_progress": 1,
                            "pending": 2,
                            "dropped": 0,
                            "current_step": "Wire retry backoff into webhook worker"
                        },
                        "writing_projects": [{"id": PROJECT, "name": "shop"}],
                        "reading_projects": [{"id": "9a0e0000-0000-4000-8000-000000000002", "name": "brand"}]
                    }]
                }),
            ));
        }
        if method == api::Method::Post && path == "/v0/local/repositories/scan" {
            return Some((
                200,
                json!({
                    "server_time": now,
                    "folders": [
                        {"folder": "/Users/ana/Code/shop", "name": "shop", "root_key": "git:shop", "is_git": true, "already_tracked": true},
                        {"folder": "/Users/ana/Code/brand-kit", "name": "brand-kit", "root_key": "git:brand-kit", "is_git": true, "already_tracked": false},
                        {"folder": "/Users/ana/Notes/roadmap", "name": "roadmap", "root_key": "folder:/Users/ana/Notes/roadmap", "is_git": false, "already_tracked": false}
                    ]
                }),
            ));
        }
        if let Some(rest) = path.strip_prefix("/v0/local/sessions/") {
            let parts: Vec<&str> = rest.split('/').filter(|p| !p.is_empty()).collect();
            match (method, parts.as_slice()) {
                (api::Method::Get, [sid, "plan"]) => {
                    return Some((
                        200,
                        json!({
                            "server_time": now,
                            "session": sid,
                            "project": PROJECT,
                            "file_path": stopped_plan(),
                            "approved": true,
                            "summary": {
                                "done": 3,
                                "in_progress": 1,
                                "pending": 2,
                                "dropped": 0,
                                "current_step": "Wire retry backoff into webhook worker"
                            },
                            "steps": [
                                {"text": "Add idempotency key column to webhook_events", "status": "done"},
                                {"text": "Parse Stripe signature header before handler", "status": "done"},
                                {"text": "Record failed attempts in dead-letter table", "status": "done"},
                                {"text": "Wire retry backoff into webhook worker", "status": "in_progress"},
                                {"text": "Add integration test for duplicate delivery", "status": "pending"},
                                {"text": "Update ops runbook in notes/rollout.md", "status": "pending"}
                            ],
                            "markdown": "## Plan (approved)\n- [x] Add idempotency key\n"
                        }),
                    ));
                }
                (api::Method::Get, [sid, "workspace"]) => {
                    return Some((
                        200,
                        json!({
                            "server_time": now,
                            "session": sid,
                            "workspaces": [
                                {"project": {"id": PROJECT, "name": "shop"}, "folder": FOLDER, "prefix": "", "access": "write", "via": "Repository project (shop)"},
                                {"project": {"id": "9a0e0000-0000-4000-8000-000000000002", "name": "brand"}, "folder": "/Users/ana/rondun/projects/brand", "prefix": "design/", "access": "read", "via": "Read-only shortcut"}
                            ],
                            "activity": [
                                {"project": {"id": PROJECT, "name": "shop"}, "path": "notes/rollout.md", "access": "write", "source": "MCP write", "at": now - 180_000},
                                {"project": {"id": "9a0e0000-0000-4000-8000-000000000002", "name": "brand"}, "path": "design/tokens.md", "access": "read", "source": "Shortcut read", "at": now - 420_000}
                            ],
                            "changed": self.changed,
                            "counted_at": self.counted_at
                        }),
                    ));
                }
                _ => {}
            }
        }
        // Big files: the machine's transfers, its setting, and Get, Free and Cancel.
        if method == api::Method::Get && path == "/v0/local/transfers" {
            return Some((
                200,
                json!({"server_time": now, "transfers": self.transfers}),
            ));
        }
        if method == api::Method::Get && path == "/v0/local/files/settings" {
            return Some((200, testkit::example("local.files_settings")));
        }
        if method == api::Method::Post
            && ["/get", "/free", "/cancel"]
                .iter()
                .any(|e| path.ends_with(e))
            && let Some(answer) = self.presence.clone()
        {
            return Some(answer);
        }
        let rest = path.strip_prefix("/v0/local/projects")?;
        let parts: Vec<&str> = rest.split('/').filter(|p| !p.is_empty()).collect();
        let find = |projects: &mut Vec<Value>, id: &str| {
            projects.iter_mut().position(|p| p["project"]["id"] == id)
        };
        Some(match (method, parts.as_slice()) {
            (api::Method::Get, []) => (200, json!({"server_time": now, "projects": self.projects})),
            (api::Method::Get, [id, "files"]) => {
                let files = self
                    .lists
                    .iter()
                    .find(|(p, _)| p == id)
                    .map(|(_, f)| f.clone())
                    .unwrap_or_default();
                (
                    200,
                    json!({"server_time": now, "project": {"id": id, "name": "shop"}, "files": files, "more": false}),
                )
            }
            (api::Method::Get, [id, "files", file, "versions"]) => {
                let mut v = testkit::example("local.file_versions");
                if let Some(f) = self
                    .lists
                    .iter()
                    .find(|(p, _)| p == id)
                    .and_then(|(_, l)| l.iter().find(|f| f["id"] == *file))
                {
                    v["file"] = f.clone();
                }
                (200, v)
            }
            (api::Method::Get, [id, "files", file, "content"]) => {
                let f = self
                    .lists
                    .iter()
                    .find(|(p, _)| p == id)
                    .and_then(|(_, l)| l.iter().find(|f| f["id"] == *file))
                    .cloned()
                    .unwrap_or_else(|| testkit::example("local.file_versions")["file"].clone());
                let text = "# Rollout checklist\n\nFollow this checklist before enabling the new checkout handler in **production**.\n\n## Staging\n- [x] Verify empty-cart guard returns `400`\n- [x] Confirm Stripe webhook retries with exponential backoff\n- [ ] Monitor error rate for 30 minutes\n\n| Step | Owner | Status |\n|---|---|---|\n| Schema migration | Ana | Done |\n| Webhook backoff | Luis | In progress |\n| Canaries | Team | Pending |\n\n> Keep the rollback command ready before shifting traffic.\n\n```sh\nrondun board --project shop\n```\n\n## Production\nDeploy after staging sign-off.\n";
                (
                    200,
                    json!({
                        "server_time": now,
                        "file": f,
                        "text": text,
                        "size": text.len(),
                        "truncated": false,
                        "binary": false
                    }),
                )
            }
            (api::Method::Post, [id, "folder"]) => {
                let i = find(&mut self.projects, id)?;
                let p = &mut self.projects[i];
                if Some(&p["folder_state"]) != body.map(|b| &b["seen"]) {
                    let mut e = testkit::example("error.stale");
                    e["current"] = Value::Null;
                    return Some((409, e));
                }
                p["folder_state"] = "ok".into();
                p["missing"] = Value::Null;
                let mut v = p.clone();
                v["server_time"] = now.into();
                (200, v)
            }
            (api::Method::Post, [id, "follow"]) => {
                let i = find(&mut self.projects, id)?;
                let p = &mut self.projects[i];
                p["follow"] = body.map_or(Value::Null, |b| b["follow"].clone());
                let mut v = p.clone();
                v["server_time"] = now.into();
                (200, v)
            }
            _ => return None,
        })
    }
}

impl FakeFiles {
    /// Puts into an answer of the fake core what the scene knows beside it: who wrote its plans,
    /// and the scene's own sessions on its board.
    fn add_hands(&self, answer: &mut Value) {
        for plan in answer
            .get_mut("plans")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            if let Some(hands) = self.hands.iter().find(|h| plan["file"] == h.plan) {
                plan["agents"] = json!(hands.tools);
                plan["session"] = json!(hands.session);
            }
        }
        if answer["items"].as_array().is_none_or(Vec::is_empty) {
            return;
        }
        for (n, tool, title) in &self.more_sessions {
            let add = |list: &mut Value, of: &str, change: &dyn Fn(&mut Value)| {
                let list = list.as_array_mut().expect("a list");
                list.retain(|v| v["id"] != id_of(of, n));
                let mut v = list
                    .iter()
                    .find(|v| v["id"] == id_of(of, "4"))
                    .expect("a working one")
                    .clone();
                v["id"] = id_of(of, n).into();
                change(&mut v);
                list.push(v);
            };
            add(&mut answer["sessions"], SESSION, &|v| {
                v["agent"] = (*tool).into();
                v["item"] = id_of(ITEM, n).into();
            });
            add(&mut answer["items"], ITEM, &|v| {
                v["title"] = (*title).into();
                v["holder"]["session"] = id_of(SESSION, n).into();
            });
        }
    }
}

/// The ids of the fake core's sessions and items, without their last digit.
const SESSION: &str = "5e55a1c0-0000-4000-8000-0000000000a";
const ITEM: &str = "17e40000-0000-4000-8000-0000000000b";

fn id_of(of: &str, n: &str) -> String {
    format!("{of}{n}")
}

/// What the core does with a decision: a link of a stop made or taken back, and the question
/// gone.
fn decide_link(links: &mut Value, choices: Option<&Value>, d: &Value) {
    let pair = |from: &Value, to: &Value| from == &d["from"] && to == &d["to"];
    let asked = links["suggestions"]
        .as_array_mut()
        .expect("a list")
        .extract_if(.., |s| pair(&s["from"], &s["to"]["session"]))
        .next();
    let list = links["links"].as_array_mut().expect("a list");
    list.retain(|l| {
        l["stopped_at"] != d["stopped_at"] || !pair(&l["from"]["session"], &l["to"]["session"])
    });
    if d["decision"] == "linked" {
        let picked = choices
            .and_then(|c| c["went_on"].as_array())
            .and_then(|c| c.iter().find(|c| c["other"]["session"] == d["to"]))
            .map(|c| c["other"].clone());
        let to = asked.map(|s| s["to"].clone()).or(picked);
        let to = to.expect("the scene links a session the core named");
        let mut l = link(stopped_end(), to, 0);
        l["stopped_at"] = d["stopped_at"].clone();
        l["back_at"] = d["back_at"].clone();
        l["current"] = d["back_at"].is_null().into();
        list.push(l);
    }
}

impl Scene {
    pub fn new(core: Arc<FakeCore>) -> Scene {
        let now = Millis(api::examples::NOW.0);
        let mut s = Scene {
            core,
            files: Arc::new(Mutex::new(FakeFiles::default())),
            model: AppModel::new(Offset(0)),
            now,
            account: api::local::AccountAnswer::SignedOut,
            wide: false,
            window: None,
            terminals: 0,
        };
        s.send(Msg::Connected {
            core_version: "0.1.0".into(),
            compatible: true,
            now,
        });
        s.model.welcome_if_first_open();
        s
    }

    /// Sends a message and answers every request it leads to, as the core would.
    pub fn send(&mut self, msg: Msg) {
        let queue = self.model.update(msg);
        self.run(queue);
    }

    /// Reads this computer's sign-in again: `account` is what the command answers.
    pub fn read_account(&mut self) {
        let mut out = Vec::new();
        self.model.read_account(&mut out);
        self.run(out);
    }

    /// Answers every request in `queue`, and those their answers lead to.
    fn run(&mut self, mut queue: Vec<Out>) {
        while let Some(out) = queue.pop() {
            // The command's answers: reads and sign-outs are answered at once; a sign-in waits.
            if let Out::ReadAccount { generation } | Out::SignOut { generation } = out {
                queue.extend(self.model.update(Msg::AccountRead {
                    generation,
                    read: Ok(self.account.clone()),
                    failed: None,
                }));
                continue;
            }
            if matches!(out, Out::OpenTerminal { .. }) {
                self.terminals += 1;
            }
            if let Out::Ask(Ask {
                id,
                method,
                path,
                body,
            }) = out
            {
                let read = self.plan_read(&path);
                let files = self
                    .files
                    .lock()
                    .unwrap()
                    .answer(method, &path, body.as_ref());
                let (status, mut body) = files.unwrap_or_else(|| {
                    self.core.answer(&api::socket::SocketRequest {
                        id,
                        method,
                        path,
                        body,
                    })
                });
                if let Some(text) = read {
                    body["size"] = text.len().into();
                    body["text"] = text.into();
                }
                self.files.lock().unwrap().add_hands(&mut body);
                // A board's sessions that are a teammate's carry that person.
                if let Some(sessions) = body.get_mut("sessions").and_then(Value::as_array_mut) {
                    let people = self.files.lock().unwrap().people.clone();
                    let limits = self.files.lock().unwrap().limit_resets.clone();
                    for v in sessions {
                        if let Some((_, at)) = limits.iter().find(|(id, _)| v["id"] == **id) {
                            v["limit_resets_at"] = (*at).into();
                        }
                        if let Some((_, name)) = people.iter().find(|(id, _)| v["id"] == **id) {
                            v["person"] = json!({
                                "id": format!("0be50000-0000-4000-8000-{:012}", name.len()),
                                "name": name
                            });
                        }
                    }
                }
                // Items the person may not take over.
                if let Some(items) = body.get_mut("items").and_then(Value::as_array_mut) {
                    let refused = self.files.lock().unwrap().no_take_over.clone();
                    for i in items {
                        if refused.iter().any(|id| i["id"] == **id)
                            && let Some(actions) = i["actions"].as_array_mut()
                        {
                            for a in actions {
                                if a["action"] == "take_over" {
                                    a["allowed"] = false.into();
                                    a["reason"] = "Ben's lease runs for 11 more minutes.".into();
                                }
                            }
                        }
                    }
                }
                queue.extend(self.model.update(Msg::Answer {
                    id,
                    status,
                    body,
                    now: self.now,
                }));
            }
        }
    }

    /// The text of a plan of the fake core, where this path asks for it.
    fn plan_read(&self, path: &str) -> Option<String> {
        let (_, file) = path.strip_suffix("/content")?.rsplit_once('/')?;
        let files = self.files.lock().unwrap();
        let plan = files.hands.iter().find(|h| h.plan == file)?;
        Some(self.core.plan_text(&plan.plan))
    }

    /// Tells the model what the core's feed would.
    pub fn feed(&mut self, kind: api::feed::FeedKind, entity: &str) {
        self.send(Msg::Event {
            repository: api::RepositoryId::new(REPO),
            kind: kind.into(),
            entity: entity.into(),
            now: self.now,
        });
    }

    /// The window's size: its own, the app's first size, or a wide one.
    pub fn size(&self) -> (f32, f32) {
        if let Some(size) = self.window {
            size
        } else if self.wide {
            (1320., 860.)
        } else {
            (
                desktop_views::brand::WINDOW_W,
                desktop_views::brand::WINDOW_H,
            )
        }
    }

    pub fn props(&self) -> (ShellProps, ScreenProps) {
        (self.model.shell_props(), self.model.screen_props(self.now))
    }
}

/// The first open: no tool connected yet.
pub fn welcome() -> Scene {
    Scene::new(FakeCore::first_open(api::examples::NOW))
}

/// The four tools after "Look for tools", before anything is connected.
pub fn tools_found() -> Scene {
    let mut s = welcome();
    let now = s.now;
    s.send(Msg::Show {
        section: Section::Tools,
        now,
    });
    s.send(Msg::LookForTools { now });
    s
}

/// All four tools found and none connected: each row offers Connect.
pub fn tools_all_found() -> Scene {
    let s = welcome();
    for tool in [
        Agent::ClaudeCode,
        Agent::Antigravity,
        Agent::Codex,
        Agent::Cursor,
    ] {
        s.core.set_tool(tool, true, ConnectionWord::NotConnected);
    }
    let mut s = s;
    let now = s.now;
    s.send(Msg::Show {
        section: Section::Tools,
        now,
    });
    s.send(Msg::LookForTools { now });
    s
}

/// Codex's review: its own hooks file.
pub fn review_codex() -> Scene {
    let mut s = tools_all_found();
    let now = s.now;
    s.send(Msg::Connect {
        tool: Agent::Codex,
        now,
    });
    s
}

/// The four tools on a busy computer: two connected.
pub fn tools_connected() -> Scene {
    let mut s = now();
    let now = s.now;
    s.send(Msg::Show {
        section: Section::Tools,
        now,
    });
    s
}

/// Tools with rondun's update in `answer`'s state: the installed app on a Mac checked at
/// start, and the list offered `answer` (a version, none, or a failure).
pub fn tools_update(answer: Result<Option<&str>, &str>) -> Scene {
    use desktop_model::updates::{Reach, UpdateState};
    let mut s = tools_connected();
    let now = s.now;
    s.send(Msg::UpdatesReach {
        reach: Reach::CommandAndApp,
        version: "0.1.2".into(),
        now,
    });
    let UpdateState::Checking { generation } = s.model.update.state().clone() else {
        panic!("it checks at start");
    };
    s.send(Msg::UpdateChecked {
        generation,
        answer: answer.map(|v| v.map(str::to_owned)).map_err(str::to_owned),
    });
    s
}

/// Tools in a development build: the version, and why it doesn't update.
pub fn tools_dev_build() -> Scene {
    use desktop_model::updates::Reach;
    let mut s = tools_connected();
    let now = s.now;
    s.send(Msg::UpdatesReach {
        reach: Reach::Nothing(
            "This copy runs from /Users/ana/src/rondun/target/debug, not ~/Applications/rondun.app, so it doesn't update itself.".into(),
        ),
        version: "0.1.2".into(),
        now,
    });
    s
}

/// The update running: downloading 0.1.3.
pub fn tools_updating() -> Scene {
    use desktop_model::updates::UpdateState;
    let mut s = tools_update(Ok(Some("0.1.3")));
    s.send(Msg::UpdateNow);
    let UpdateState::Running { generation, .. } = s.model.update.state().clone() else {
        panic!("Update runs");
    };
    s.send(Msg::UpdateStep {
        generation,
        step: rules::update::Update::Downloading {
            version: "0.1.3".into(),
        },
    });
    s
}

/// The review of connecting Claude Code.
pub fn review() -> Scene {
    let mut s = tools_found();
    let now = s.now;
    s.send(Msg::Connect {
        tool: Agent::ClaudeCode,
        now,
    });
    s
}

/// The review after the settings file turned out to be read-only.
pub fn review_denied() -> Scene {
    let mut s = review();
    s.core.fail_next_apply(ApplyFailure::ReadOnly);
    let now = s.now;
    s.send(Msg::Apply { now });
    s
}

/// The review after the file changed since the preview: the new lines are shown.
pub fn review_changed() -> Scene {
    let mut s = review();
    s.core.fail_next_apply(ApplyFailure::Changed);
    let now = s.now;
    s.send(Msg::Apply { now });
    s
}

/// Waiting for the first session after connecting.
pub fn first_steps() -> Scene {
    let mut s = review();
    let now = s.now;
    s.send(Msg::Apply { now });
    s
}

/// Now on a busy computer: one stopped, one quiet, working and waiting sessions, one ended.
pub fn now() -> Scene {
    Scene::new(FakeCore::demo(api::examples::NOW))
}

/// Sessions in a team: Ana's own, Ben's and Chloe's, with their badges and names.
pub fn now_team() -> Scene {
    let mut s = now();
    s.account = ana_signed_in();
    let id = |n: u32| format!("5e55a1c0-0000-4000-8000-0000000000a{n}");
    s.files.lock().unwrap().people = vec![
        (id(2), "Ben".into()),
        (id(3), "Ben".into()),
        (id(5), "Chloe".into()),
    ];
    let now = s.now;
    s.send(Msg::Show {
        section: Section::Settings,
        now,
    });
    s.send(Msg::SetSettingsTab {
        tab: desktop_model::app::SettingsTab::Account,
        now,
    });
    s.feed(api::feed::FeedKind::Session, &id(2));
    s.send(Msg::Show {
        section: Section::Now,
        now,
    });
    s
}

/// Their turn, with its pill on: Chloe's session waits for Chloe, and Ben's stopped one is
/// not Ana's to take over.
pub fn now_their_turn() -> Scene {
    let mut s = now_team();
    let ben = "5e55a1c0-0000-4000-8000-0000000000a3";
    s.files
        .lock()
        .unwrap()
        .no_take_over
        .push("17e40000-0000-4000-8000-0000000000b3".into());
    s.core
        .set_word(ben, SessionWord::Stopped, Some(PauseReason::RateLimit));
    s.feed(api::feed::FeedKind::Session, ben);
    s.send(Msg::SetSessionsFilter(
        desktop_model::now::Filter::TheirTurn,
    ));
    s
}

/// Sessions filtered to Ben's, from his name under "Agents now".
pub fn now_person() -> Scene {
    let mut s = now_team();
    s.send(Msg::FilterPerson(Some(
        desktop_model::now::Whose::Teammate("Ben".into()),
    )));
    s
}

/// Sessions with the Working pill on.
pub fn now_pill() -> Scene {
    let mut s = now();
    s.send(Msg::SetSessionsFilter(desktop_model::now::Filter::Working));
    s
}

/// Every kind of card: my stopped session, a teammate's to take over, a plan to approve, a
/// file kept in two versions (the copy made on this computer: Keep mine, Keep theirs, Keep
/// both) and an offer to share a project.
pub fn now_cards() -> Scene {
    now_cards_with(true)
}

/// [`now_cards`] with the copy made on another computer: Use the copy, Keep the file, Keep
/// both.
pub fn now_two_versions_plain() -> Scene {
    let mut s = now_cards_with(false);
    s.wide = true;
    select_two_versions(&mut s);
    s
}

/// [`now_cards`] after Keep mine: the card leaves at once, and the answer waits for the time to
/// undo it ("Keeping your version of notes/rollout.md · Undo").
pub fn now_keeping() -> Scene {
    let mut s = now_cards();
    press(&mut s, "Keep mine");
    s
}

fn now_cards_with(made_here: bool) -> Scene {
    let mut s = now_team();
    let mut conflict = project("ok");
    conflict["counts"]["conflicts"] = 1.into();
    // In Ana's own team, which her sign-in has: the answers may be given.
    conflict["team"] = "7ea40000-0000-4000-8000-000000000001".into();
    let mut files = synced_files();
    files[0]["word"] = "conflict".into();
    let mut copy = file(20, "", "synced", 1);
    copy["path"] = rules::project_file::conflict_path(
        "notes/rollout.md",
        &machine_name(),
        Millis(copy["changed_at"].as_i64().unwrap()),
        |_| false,
    )
    .into();
    copy["conflict_of"] = "notes/rollout.md".into();
    copy["copy"] = json!({
        "original": files[0]["id"].clone(),
        "made_here": made_here,
        "answers": [
            {"answer": "use_copy", "allowed": true},
            {"answer": "keep_file", "allowed": true},
            {"answer": "keep_both", "allowed": true},
        ],
    });
    files.push(copy);
    let mut offer = machine_project();
    offer["project"] = json!({"id": "9a0e0000-0000-4000-8000-000000000002", "name": "brand"});
    offer["folder"] = "/Users/ana/rondun/projects/brand".into();
    offer["repositories"] = json!([{"id": "0b8e3c3e-5d1a-4f2e-9b7a-00000000b4a0", "name": "brand-kit", "home": "team"}]);
    offer["share_to"] = json!({"id": "7ea70000-0000-4000-8000-000000000001", "name": "Acme"});
    let mut search = plan(
        22,
        (PROJECT, "shop"),
        (
            "personal/plans/2026-05-02-speed-up-the-product-search.md",
            "Speed up the product search",
        ),
        (0, 0, 5),
        (Some(4), None),
        &["claude-code"],
        2,
    );
    search["approved"] = false.into();
    {
        let mut f = s.files.lock().unwrap();
        f.projects = vec![conflict, offer];
        f.lists = vec![(PROJECT.into(), files)];
        f.plans = vec![search];
    }
    let now = s.now;
    for section in [Section::Files, Section::Plans, Section::Now] {
        s.send(Msg::Show { section, now });
    }
    s
}

/// Presses the first button of a card on Sessions whose label is `label`, as a click does.
pub fn press(s: &mut Scene, label: &str) {
    let action = s
        .model
        .now_props(s.now)
        .groups
        .into_iter()
        .flat_map(|g| g.cards)
        .flat_map(|c| c.answers.into_iter().chain(c.aside))
        .find(|a| a.label == label)
        .unwrap_or_else(|| panic!("no button {label}"))
        .action;
    let msg = action.msg(s.now, String::new).expect("a message");
    s.send(msg);
}

/// [`now`] after Clear on the session that waits for Ana: it leaves the list and the counts,
/// the line at the bottom says so with Undo, and "1 put aside · Show" ends the list. The
/// Working pill is on, so the end of the list fits in the picture.
pub fn now_aside() -> Scene {
    let mut s = now();
    press(&mut s, "Clear");
    s.send(Msg::SetSessionsFilter(desktop_model::now::Filter::Working));
    s
}

/// [`now_aside`] with the cards put aside shown, each with Bring back.
pub fn now_aside_shown() -> Scene {
    let mut s = now_aside();
    s.send(Msg::ShowAside(true));
    s
}

/// [`now_cards`] after Share with Acme: the card leaves at once, and the share waits for the
/// time to undo it ("Sharing brand with Acme · Undo").
pub fn now_sharing() -> Scene {
    let mut s = now_cards();
    press(&mut s, "Share with Acme");
    s
}

/// [`now_cards`] in a wide window with the card of a file kept in two versions selected with the
/// arrow keys: its buttons show their number keys, and no session shows beside the list.
pub fn now_keys() -> Scene {
    let mut s = now_cards();
    s.wide = true;
    select_two_versions(&mut s);
    s
}

/// [`now_cards`] in a wide window with the selection moved down to the last card, the offer to
/// share, which starts below the window: the list scrolls it into view.
pub fn now_keys_down() -> Scene {
    let mut s = now_cards();
    s.wide = true;
    select_down_to(&mut s, "share_offer");
    s
}

/// Moves the selection down to the card of two versions, as the arrow keys do.
fn select_two_versions(s: &mut Scene) {
    select_down_to(s, "two_versions");
}

/// Moves the selection down, as the arrow keys do, until a card whose id holds `card` is
/// selected.
fn select_down_to(s: &mut Scene, card: &str) {
    for _ in 0..8 {
        if s.model
            .selected_file
            .as_deref()
            .is_some_and(|f| f.contains(card))
        {
            break;
        }
        let now = s.now;
        s.send(Msg::SessionsKey {
            key: desktop_model::sessions::SessionsKey::Down,
            typing: false,
            now,
        });
    }
}

/// [`now_cards`] in a wide window: the selected session beside the list.
pub fn now_wide() -> Scene {
    let mut s = now_cards();
    s.wide = true;
    s
}

/// [`now`] in a wide window, alone.
pub fn now_wide_mine() -> Scene {
    let mut s = now();
    s.wide = true;
    s
}

/// The session that waits for Ana's next message, selected in a wide window: its card and its
/// pane each offer "Ask Antigravity to review", with the number of its key.
pub fn now_ask_review() -> Scene {
    let mut s = now();
    s.wide = true;
    s.send(Msg::SelectSession(api::SessionId::new(WAITING)));
    s
}

/// [`now_ask_review`] after the review could not start: the card and the pane say why.
pub fn now_ask_review_refused() -> Scene {
    let mut s = now_ask_review();
    s.model.review_error = Some((
        api::SessionId::new(WAITING),
        "Antigravity was not found on this computer.".into(),
    ));
    s
}

/// The session of the demo that works in Antigravity.
pub const WORKING: &str = "5e55a1c0-0000-4000-8000-0000000000a3";

fn link_suggestion(from: &str, to: Value, reason: &str) -> Value {
    let now = api::examples::NOW.0;
    json!({
        "from": from,
        "stopped_at": now - 4 * 60_000,
        "to": to,
        "reason": reason,
        "at": now - 60_000
    })
}

fn antigravity_end() -> Value {
    json!({"session": WORKING, "agent": "antigravity", "title": "Go on with the empty cart fix"})
}

fn stopped_end() -> Value {
    json!({"session": STOPPED, "agent": "claude-code", "title": "Checkout fails when the cart is empty"})
}

/// The link of a stop `minutes_ago`, which the person may take back.
fn link(from: Value, to: Value, minutes_ago: i64) -> Value {
    json!({
        "from": from,
        "to": to,
        "stopped_at": api::examples::NOW.0 - minutes_ago * 60_000,
        "current": true,
        "actions": [{"action": "remove_link", "allowed": true}]
    })
}

/// [`link`] of a stop its source worked past, `back` minutes ago.
fn earlier_link(from: Value, to: Value, minutes_ago: i64, back: i64) -> Value {
    let mut l = link(from, to, minutes_ago);
    l["back_at"] = (api::examples::NOW.0 - back * 60_000).into();
    l["current"] = false.into();
    l
}

/// [`now`] with a core that knows links, and `suggestions` to ask about.
fn now_with_links(suggestions: Value) -> Scene {
    let mut s = now();
    with_links(&mut s, json!([]), suggestions);
    s
}

/// The core says these `links`, and asks about these `suggestions`.
fn with_links(s: &mut Scene, links: Value, suggestions: Value) {
    s.files.lock().unwrap().links = Some(json!({
        "machine": "3ac40000-0000-4000-8000-000000000001",
        "links": links,
        "suggestions": suggestions
    }));
    s.feed(api::feed::FeedKind::Session, STOPPED);
}

/// The stopped session, selected in a wide window: Antigravity worked on its plan after it
/// stopped, and rondun asks whether the work went on there.
pub fn now_link_ask() -> Scene {
    let mut s = now_with_links(json!([link_suggestion(
        STOPPED,
        antigravity_end(),
        "same_plan"
    )]));
    s.wide = true;
    s.send(Msg::SelectSession(api::SessionId::new(STOPPED)));
    s
}

/// [`now_link_ask`] in a window of the first size, where the question shows under the list.
pub fn now_link_ask_small() -> Scene {
    let mut s = now_link_ask();
    s.wide = false;
    s
}

/// An older chat that went quiet and holds no work: its row has the short question, and beside
/// the list two sessions fit, so rondun doesn't name one.
pub fn now_link_which() -> Scene {
    let quiet = "5e55a1c0-0000-4000-8000-0000000000a2";
    let mut s = now_with_links(json!([
        link_suggestion(quiet, antigravity_end(), "same_plan"),
        link_suggestion(
            quiet,
            json!({"session": WAITING, "agent": "claude-code", "title": "Fix the flaky cart test"}),
            "returned"
        ),
    ]));
    s.wide = true;
    let board = s
        .model
        .boards
        .get_mut(&api::RepositoryId::new(REPO))
        .and_then(|b| b.data_mut())
        .expect("the board");
    board
        .items
        .retain(|i| i.title != "Rename the price helpers");
    s.send(Msg::SelectSession(api::SessionId::new(quiet)));
    s
}

/// The question answered with [Link sessions]: the stopped session left the list, the other one
/// is selected, and the line at the bottom can undo it.
pub fn now_linked() -> Scene {
    let mut s = now_link_ask();
    press_link(&mut s, "Link sessions");
    s
}

/// Presses a button of the question beside the list.
fn press_link(s: &mut Scene, label: &str) {
    let action = s
        .model
        .now_props(s.now)
        .selected
        .and_then(|p| p.link)
        .and_then(|l| l.ask)
        .and_then(|a| a.answers.into_iter().find(|b| b.label == label))
        .expect("the button")
        .action;
    let msg = action.msg(s.now, String::new).expect("a message");
    s.send(msg);
}

/// The picker, opened from the question, with a session chosen.
pub fn link_picker() -> Scene {
    let mut s = now_link_ask();
    open_picker(&mut s, few_choices());
    s
}

/// Opens the picker from the question, with `choices` in it and Antigravity's session chosen.
fn open_picker(s: &mut Scene, choices: Value) {
    s.files.lock().unwrap().link_choices = Some(choices);
    press_link(s, "Choose another session");
    pick_link(s, WORKING, 4);
}

/// Chooses `other` in the picker: the work went there after the stop `minutes_ago`.
fn pick_link(s: &mut Scene, other: &str, minutes_ago: i64) {
    s.send(Msg::PickLink(desktop_model::links::LinkPick {
        went_on: true,
        other: api::SessionId::new(other),
        stopped_at: api::Time(api::examples::NOW.0 - minutes_ago * 60_000),
    }));
}

pub fn few_choices() -> Value {
    let at = |min: i64| api::examples::NOW.0 - min * 60_000;
    json!({
        "server_time": at(0),
        "session": STOPPED,
        "went_on": [
            {"other": antigravity_end(), "stopped_at": at(4), "word": "working", "worked_at": at(1),
             "folder": "/Users/ana/Code/shop", "reason": "same_plan"},
            {"other": {"session": "5e55a1c0-0000-4000-8000-0000000000a4", "agent": "claude-code",
                       "title": "Speed up the product search"},
             "stopped_at": at(4), "word": "working", "worked_at": at(0),
             "folder": "/Users/ana/Code/shop/wt/checkout"}
        ],
        "came_from": [
            {"other": {"session": WAITING, "agent": "claude-code", "title": "Fix the flaky cart test"},
             "stopped_at": at(12), "word": "waiting", "worked_at": at(12)},
            {"other": {"session": "5e55a1c0-0000-4000-8000-0000000000a7", "agent": "opencode"},
             "stopped_at": at(60 * 30), "word": "ended", "worked_at": at(60 * 30)}
        ]
    })
}

/// [`link_picker`] in a window of the first size.
pub fn link_picker_small() -> Scene {
    let mut s = link_picker();
    s.wide = false;
    s
}

/// The picker with something typed: only what matches shows, and the chosen session with it.
pub fn link_picker_search() -> Scene {
    let mut s = link_picker();
    s.send(Msg::SetLinkSearch("cart".into()));
    s
}

pub fn link_picker_no_match() -> Scene {
    let mut s = link_picker();
    s.send(Msg::SetLinkSearch("missing".into()));
    s
}

/// The picker with all it can hold: 200 sessions in each list, some at an earlier stop, some in
/// another repository on another machine.
pub fn link_picker_long() -> Scene {
    let at = |min: i64| api::examples::NOW.0 - min * 60_000;
    let choice = |list: usize, i: usize| {
        let agent = ["claude-code", "codex", "antigravity", "opencode"][i % 4];
        let min = 4 + i as i64 * 25;
        let mut c = json!({
            "other": {"session": format!("5e55a1c0-0000-4000-8{list:03}-{i:012}"), "agent": agent,
                      "title": format!("Part {} of the checkout work", i + 1)},
            "stopped_at": at(if list == 0 { 4 } else { min }),
            "word": "ended", "worked_at": at(min), "folder": "/Users/ana/Code/shop"
        });
        if i % 5 == 2 {
            c["other"]["machine"] =
                json!({"id": "3ac40000-0000-4000-8000-000000000002", "name": "Mac mini"});
            c["other"]["repository"] =
                json!({"id": NOTES_REPO, "name": "notes", "home": "team", "team": null});
        }
        c
    };
    let mut c = few_choices();
    for i in 0..198 {
        c["went_on"].as_array_mut().unwrap().push(choice(0, i));
        c["came_from"].as_array_mut().unwrap().push(choice(1, i));
    }
    c["went_on"].as_array_mut().unwrap().truncate(198);
    // The same session at two earlier stops: the times tell them apart.
    for (stopped, back) in [(95, 60), (200, 150)] {
        let mut old = c["went_on"][0].clone();
        old["stopped_at"] = at(stopped).into();
        old["back_at"] = at(back).into();
        old["reason"] = Value::Null;
        c["went_on"].as_array_mut().unwrap().push(old);
    }
    let mut s = now_link_ask();
    open_picker(&mut s, c);
    s
}

/// [`link_picker_long`] in a window of the first size, with an earlier stop chosen.
pub fn link_picker_earlier() -> Scene {
    let mut s = link_picker_long();
    s.wide = false;
    pick_link(&mut s, WORKING, 200);
    s
}

/// The repository of the stopped session, in a team with others.
pub fn shop_in_acme() -> Value {
    json!({
        "folder": "/Users/ana/Code/shop",
        "is_git": true,
        "checkouts": ["/Users/ana/Code/shop"],
        "team": ACME_TEAM,
        "repository": {"id": REPO, "name": "shop", "home": "team", "team": ACME_TEAM}
    })
}

/// The picker of a session with two plans, in a team: which plan goes with the link, and who
/// sees it.
pub fn link_picker_plan() -> Scene {
    let plan = |n: u32, path: &str, title: &str| {
        json!({"project": PROJECT, "file": format!("f11e0000-0000-4000-8000-{n:012}"),
               "path": path, "title": title})
    };
    let mut c = few_choices();
    c["went_on"][0]["in_team"] = true.into();
    c["plans"] = json!([
        plan(
            4,
            "personal/plans/checkout-fails-when-the-cart-is-empty.md",
            "Checkout fails when the cart is empty"
        ),
        plan(5, "plans/refunds.md", "Refunds"),
    ]);
    let shop = vec![shop_in_acme()];
    let mut s = moves_with(ana_signed_in(), Vec::new(), shop, Section::Now);
    let asked = link_suggestion(STOPPED, antigravity_end(), "same_plan");
    with_links(&mut s, json!([]), json!([asked]));
    s.send(Msg::SelectSession(api::SessionId::new(STOPPED)));
    open_picker(&mut s, c);
    s
}

/// A teammate's session whose work went on in another repository, on its own screen: the line
/// says where, and there is nothing to link or take back.
pub fn work_teammate_linked() -> Scene {
    let mut s = now_team();
    let speed = "5e55a1c0-0000-4000-8000-0000000000a4";
    s.files
        .lock()
        .unwrap()
        .people
        .push((speed.into(), "Ben".into()));
    let quiet = "5e55a1c0-0000-4000-8000-0000000000a2";
    let bens = |mut end: Value| {
        end["person"] = json!({"id": "0be50000-0000-4000-8000-000000000003", "name": "Ben"});
        end["machine"] =
            json!({"id": "3ac40000-0000-4000-8000-000000000003", "name": "Ben's MacBook"});
        end
    };
    let mut to = bens(json!({"session": speed, "agent": "claude-code",
                             "title": "Speed up the product search"}));
    to["repository"] =
        json!({"id": NOTES_REPO, "name": "landing-page", "home": "team", "team": null});
    let from =
        json!({"session": quiet, "agent": "antigravity", "title": "Rename the price helpers"});
    let mut l = link(bens(from), to, 4);
    l["actions"] = json!([{"action": "remove_link", "allowed": false,
                           "reason": "Only the person of the sessions does."}]);
    with_links(&mut s, json!([l]), json!([]));
    s.send(Msg::OpenWork {
        session: api::SessionId::new(quiet),
    });
    s
}

/// The same teammate's session in History, with the row's word.
pub fn history_teammate_linked() -> Scene {
    let mut s = work_teammate_linked();
    let now = s.now;
    s.send(Msg::Show {
        section: Section::History,
        now,
    });
    s
}

/// The stopped session's own screen: its work is in Antigravity now, and went to other sessions
/// before.
pub fn work_past_links() -> Scene {
    let mut s = now();
    let mut elsewhere = json!({"session": "5e55a1c0-0000-4000-8000-0000000000b7",
                               "agent": "opencode", "title": "Try the cart fix in the notes"});
    elsewhere["machine"] =
        json!({"id": "3ac40000-0000-4000-8000-000000000002", "name": "Mac mini"});
    let links = json!([
        link(stopped_end(), antigravity_end(), 4),
        earlier_link(stopped_end(), antigravity_end(), 95, 60),
        earlier_link(stopped_end(), elsewhere, 200, 150),
    ]);
    with_links(&mut s, links, json!([]));
    s.send(Msg::OpenWork {
        session: api::SessionId::new(STOPPED),
    });
    s
}

/// The same session, whose work came back: the past links show beside the list too.
pub fn now_past_links() -> Scene {
    let mut s = now();
    let links = json!([
        earlier_link(stopped_end(), antigravity_end(), 95, 60),
        earlier_link(stopped_end(), antigravity_end(), 200, 150),
    ]);
    with_links(&mut s, links, json!([]));
    s.wide = true;
    s.send(Msg::SelectSession(api::SessionId::new(STOPPED)));
    s
}

/// Settings of a core that has the switch for the questions.
pub fn settings_link_questions() -> Scene {
    let mut s = now();
    s.files.lock().unwrap().link_questions = Some("on");
    let now = s.now;
    s.send(Msg::Show {
        section: Section::Settings,
        now,
    });
    s
}

/// Settings with every default of this machine, where turning the questions off wasn't saved.
pub fn settings_not_saved() -> Scene {
    let mut s = settings_link_questions();
    s.account = ana_signed_in();
    s.read_account();
    s.files.lock().unwrap().settings_change = Some((
        409,
        json!({"error": {"code": "stale", "message": "This changed since you read it. Nothing was saved."}}),
    ));
    let now = s.now;
    s.send(Msg::SetLinkQuestions { on: false, now });
    s
}

/// The linked session on its own screen: where its work went on, and nothing to hand over.
pub fn work_linked() -> Scene {
    let mut s = now_linked();
    s.wide = false;
    s.send(Msg::OpenWork {
        session: api::SessionId::new(STOPPED),
    });
    s
}

/// The session the work went to, on its own screen.
pub fn work_came_from() -> Scene {
    let mut s = now_linked();
    s.wide = false;
    s.send(Msg::OpenWork {
        session: api::SessionId::new(WORKING),
    });
    s
}

/// The stopped session, whose work went to the other one after it had come from there: two
/// lines about one session.
pub fn work_there_and_back() -> Scene {
    let mut s = now();
    let mut back = link(antigravity_end(), stopped_end(), 5);
    back["current"] = false.into();
    let links = json!([link(stopped_end(), antigravity_end(), 4), back]);
    with_links(&mut s, links, json!([]));
    s.wide = false;
    s.send(Msg::OpenWork {
        session: api::SessionId::new(STOPPED),
    });
    s
}

/// The stopped session on its own screen, with the question.
pub fn work_link_ask() -> Scene {
    let mut s = now_link_ask();
    s.wide = false;
    s.send(Msg::OpenWork {
        session: api::SessionId::new(STOPPED),
    });
    s
}

/// History, with the linked session in it.
pub fn history_linked() -> Scene {
    let mut s = now_linked();
    s.wide = false;
    let now = s.now;
    s.send(Msg::Show {
        section: Section::History,
        now,
    });
    s
}

/// The session of the demo that waits for Ana's next message.
pub const WAITING: &str = "5e55a1c0-0000-4000-8000-0000000000a5";

/// [`now_wide_mine`] with the files the selected session changed: each with the lines added
/// and removed at its checkpoint, a binary file without, and a file only the checkpoint lists.
pub fn now_changed() -> Scene {
    let now = api::examples::NOW.0;
    let ago = |m: i64| now - m * 60_000;
    with_changed(
        json!([
            {"path": "src/checkout/cart.rs", "at": ago(3), "added": 31, "removed": 4},
            {"path": "src/checkout/cart_test.rs", "at": ago(5), "added": 58, "removed": 0},
            {"path": "src/checkout/totals.rs", "at": ago(12), "added": 6, "removed": 6},
            {"path": "assets/empty-cart.png", "at": ago(14)},
            {"path": "Cargo.lock", "added": 2, "removed": 2}
        ]),
        Some(ago(2)),
    )
}

/// [`now_changed`] in a folder without git: the files the session edited, without counts.
pub fn now_changed_plain() -> Scene {
    let now = api::examples::NOW.0;
    let ago = |m: i64| now - m * 60_000;
    with_changed(
        json!([
            {"path": "notes/cart.md", "at": ago(3)},
            {"path": "notes/totals.md", "at": ago(12)}
        ]),
        None,
    )
}

fn with_changed(changed: Value, counted_at: Option<i64>) -> Scene {
    let mut s = now_wide_mine();
    {
        let mut f = s.files.lock().unwrap();
        f.changed = changed.as_array().cloned().unwrap_or_default();
        f.counted_at = counted_at;
    }
    // Select again, so the workspace is read with the files above.
    s.model.selected = None;
    let now = s.now;
    s.send(Msg::Show {
        section: Section::Now,
        now,
    });
    s
}

/// [`now`] with the stopped session's usage limit resetting at 18:00, later today: the line
/// on its card and "Wait until 18:00".
pub fn now_limit_today() -> Scene {
    with_limit(api::examples::NOW.0 + 6 * 3_600_000)
}

/// [`now`] with the limit resetting tomorrow at 09:00.
pub fn now_limit_tomorrow() -> Scene {
    with_limit(api::examples::NOW.0 + 21 * 3_600_000)
}

/// [`now`] with the limit reset five minutes ago: the card says so and has its usual answers.
pub fn now_limit_reset() -> Scene {
    with_limit(api::examples::NOW.0 - 5 * 60_000)
}

fn with_limit(at: i64) -> Scene {
    let mut s = now();
    s.files.lock().unwrap().limit_resets = vec![(STOPPED.into(), at)];
    s.feed(api::feed::FeedKind::Session, STOPPED);
    s
}

/// Now with the core gone: the banner, and writes off.
pub fn now_offline() -> Scene {
    let mut s = now();
    let now = Millis(s.now.0 + 60_000);
    s.now = now;
    s.send(Msg::Disconnected { now });
    s
}

/// Now with a tool connected and nothing running yet.
pub fn now_empty() -> Scene {
    let mut s = first_steps();
    let now = s.now;
    s.send(Msg::Show {
        section: Section::Now,
        now,
    });
    s
}

pub fn history_empty() -> Scene {
    let mut s = now_empty();
    let now = s.now;
    s.send(Msg::Show {
        section: Section::History,
        now,
    });
    s
}

pub fn now_filter_empty() -> Scene {
    let mut s = now_person();
    s.send(Msg::SetSessionsFilter(desktop_model::now::Filter::YourTurn));
    s
}

/// The stopped piece of work.
pub fn work_stopped() -> Scene {
    let mut s = now();
    s.send(Msg::OpenWork {
        session: api::SessionId::new(STOPPED),
    });
    s
}

/// Continue: Antigravity picked.
pub fn continue_picking() -> Scene {
    let mut s = work_stopped();
    s.send(Msg::OpenContinue);
    s.send(Msg::PickTool(Agent::Antigravity));
    s
}

/// Continue: offered, waiting for Antigravity to start.
pub fn continue_waiting() -> Scene {
    let mut s = continue_picking();
    let now = s.now;
    s.send(Msg::Continue {
        takeover: api::TakeoverId::new(TAKEOVER),
        now,
    });
    s
}

/// Continued: Antigravity started; the old session shows the joint.
pub fn continued() -> Scene {
    let mut s = continue_waiting();
    s.core.accept_takeover(TAKEOVER, Agent::Antigravity);
    s.feed(api::feed::FeedKind::Takeover, TAKEOVER);
    s.feed(api::feed::FeedKind::Session, STOPPED);
    s
}

/// History after the takeover.
pub fn history() -> Scene {
    let mut s = continued();
    let now = s.now;
    s.send(Msg::Show {
        section: Section::History,
        now,
    });
    s
}

/// A session stops while the app watches: Now shows it on top.
pub fn now_after_a_stop() -> Scene {
    let mut s = now();
    let id = s
        .core
        .board()
        .sessions
        .iter()
        .find(|v| v.word.known() == Some(SessionWord::Working))
        .map(|v| v.id.as_str().to_owned())
        .expect("a working session");
    s.core
        .set_word(&id, SessionWord::Stopped, Some(PauseReason::RateLimit));
    s.feed(api::feed::FeedKind::Session, &id);
    s
}

/// Files on a busy computer: the core lists `projects`, and `files` for project `shop`; the
/// list is read as the app would, after a files event.
pub fn files_with(projects: Vec<Value>, files: Vec<Value>, open: bool) -> Scene {
    let mut s = now();
    {
        let mut f = s.files.lock().unwrap();
        f.projects = projects;
        f.lists = vec![(PROJECT.into(), files)];
    }
    let now = s.now;
    s.send(Msg::Show {
        section: Section::Files,
        now,
    });
    if open {
        s.send(Msg::OpenProject {
            project: api::ProjectId::new(PROJECT),
            now,
        });
    }
    s
}

/// A file of `shop` as the core's example for a big file in `state` (`here`, `not_here`,
/// `coming`, `going`, `sending`), at `path`, as file `i`.
pub fn big_file(i: usize, state: &str, path: &str) -> Value {
    let mut f = testkit::example(&format!("local.file.{state}"));
    f.as_object_mut().unwrap().remove("server_time");
    f["id"] = format!("f11e0000-0000-4000-8000-{i:012}").into();
    f["path"] = path.into();
    let id = f["id"].clone();
    if let Some(t) = f["stored"].get_mut("transfer").filter(|t| t.is_object()) {
        t["file"] = id;
        t["path"] = path.into();
    }
    f
}

/// A small picture on disk for the preview of `design/hero.png`: a sky over a hill, drawn
/// once into the system's temporary folder, as a plain 24-bit BMP (no encoder needed).
pub fn preview_on_disk() -> String {
    let path = std::env::temp_dir()
        .join("rondun-scenes")
        .join("hero.small.bmp");
    if !path.exists() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let (w, h) = (384u32, 256u32);
        let row = (w * 3).div_ceil(4) * 4;
        let size = 54 + row * h;
        let mut b: Vec<u8> = Vec::with_capacity(size as usize);
        b.extend_from_slice(b"BM");
        for v in [size, 0, 54, 40] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        b.extend_from_slice(&(w as i32).to_le_bytes());
        b.extend_from_slice(&(h as i32).to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&24u16.to_le_bytes());
        for v in [0u32, row * h, 2835, 2835, 0, 0] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        // Rows go from the bottom up; each pixel is blue, green, red.
        for y in (0..h).rev() {
            for x in 0..w {
                let (xf, yf) = (x as f32, y as f32);
                let hill = h as f32 * 0.62 - (xf / w as f32 * 3.1).sin() * 34.0;
                let sun = ((xf - 280.0).powi(2) + (yf - 70.0).powi(2)).sqrt() < 26.0;
                let [r, g, bl] = if sun {
                    [250.0, 214.0, 120.0]
                } else if yf > hill {
                    let d = ((yf - hill) / 90.0).min(1.0);
                    [70.0 - 30.0 * d, 128.0 - 40.0 * d, 76.0 - 20.0 * d]
                } else {
                    let d = yf / hill;
                    [96.0 + 90.0 * d, 150.0 + 70.0 * d, 214.0 + 30.0 * d]
                };
                b.extend_from_slice(&[bl as u8, g as u8, r as u8]);
            }
            b.resize(b.len() + (row - w * 3) as usize, 0);
        }
        std::fs::write(&path, b).unwrap();
    }
    path.to_string_lossy().into_owned()
}

/// Project files, big and small: a text file, a picture here with its preview, a video not
/// here, a recording coming at 40% and a picture being sent.
pub fn big_files() -> Vec<Value> {
    let mut text = file(0, "notes/rollout.md", "synced", 12);
    text["stored"] = json!({"place": "database", "kind": "text", "media_type": "text/markdown", "preview": "none"});
    let mut hero = big_file(1, "here", "design/hero.png");
    hero["stored"]["preview_path"] = preview_on_disk().into();
    let mut video = big_file(2, "not_here", "media/launch-video.mov");
    video["size"] = 1_288_490_189_i64.into();
    video["stored"]["kind"] = "video".into();
    video["stored"]["media_type"] = "video/quicktime".into();
    video["stored"]["facts"] = json!({"width": 3840, "height": 2160, "duration_ms": 754_000});
    video["stored"]["preview"] = "none".into();
    video["stored"]
        .as_object_mut()
        .unwrap()
        .remove("preview_path");
    let mut talk = big_file(3, "coming", "media/standup.m4a");
    talk["size"] = 52_428_800.into();
    talk["stored"]["kind"] = "sound".into();
    talk["stored"]["media_type"] = "audio/mp4".into();
    talk["stored"]["facts"] = json!({"duration_ms": 1_802_000});
    talk["stored"]["preview"] = "none".into();
    talk["stored"]
        .as_object_mut()
        .unwrap()
        .remove("preview_path");
    talk["stored"]["transfer"]["done_bytes"] = 20_971_520.into();
    talk["stored"]["transfer"]["total_bytes"] = 52_428_800.into();
    let mut deck = big_file(4, "sending", "design/pitch.pdf");
    deck["size"] = 18_874_368.into();
    deck["stored"]["kind"] = "pdf".into();
    deck["stored"]["media_type"] = "application/pdf".into();
    deck["stored"]["facts"] = json!({"pages": 24});
    deck["stored"]["preview"] = "none".into();
    deck["stored"]
        .as_object_mut()
        .unwrap()
        .remove("preview_path");
    deck["stored"]["transfer"]["done_bytes"] = 6_291_456.into();
    deck["stored"]["transfer"]["total_bytes"] = 18_874_368.into();
    vec![text, hero, video, talk, deck]
}

/// [`big_files`] in `shop`, opened, with the machine's two transfers.
pub fn files_big() -> Scene {
    let files = big_files();
    let transfers = vec![
        files[3]["stored"]["transfer"].clone(),
        files[4]["stored"]["transfer"].clone(),
    ];
    let mut p = project("ok");
    p["counts"]["files"] = 5.into();
    p["counts"]["not_here"] = 1.into();
    let mut s = now();
    {
        let mut f = s.files.lock().unwrap();
        f.projects = vec![p];
        f.lists = vec![(PROJECT.into(), files)];
        f.transfers = transfers;
    }
    let now = s.now;
    s.send(Msg::Show {
        section: Section::Files,
        now,
    });
    s.send(Msg::OpenProject {
        project: api::ProjectId::new(PROJECT),
        now,
    });
    s.wide = true;
    s
}

/// [`files_big`] on the list of projects: the line counts the file not on this machine.
pub fn files_big_projects() -> Scene {
    let mut s = files_big();
    let now = s.now;
    // Files shows every project again; the one opened is closed.
    s.send(Msg::Show {
        section: Section::Files,
        now,
    });
    s
}

/// The picture's own view: its facts and the large preview.
pub fn files_big_picture() -> Scene {
    let mut s = files_big();
    let now = s.now;
    s.send(Msg::OpenFileHistory {
        project: api::ProjectId::new(PROJECT),
        file: api::ProjectFileId::new("f11e0000-0000-4000-8000-000000000001"),
        now,
    });
    s
}

/// The video's own view: not on this machine, so Get and no Open.
pub fn files_big_video() -> Scene {
    let mut s = files_big();
    let now = s.now;
    s.send(Msg::OpenFileHistory {
        project: api::ProjectId::new(PROJECT),
        file: api::ProjectFileId::new("f11e0000-0000-4000-8000-000000000002"),
        now,
    });
    s
}

/// The picture's preview is gone from disk: the row and the view still draw.
pub fn files_big_preview_gone() -> Scene {
    let mut files = big_files();
    files[1]["stored"]["preview_path"] = "/nowhere/rondun/previews/gone.small.jpg".into();
    let mut s = files_with(vec![project("ok")], files, true);
    let now = s.now;
    s.send(Msg::OpenFileHistory {
        project: api::ProjectId::new(PROJECT),
        file: api::ProjectFileId::new("f11e0000-0000-4000-8000-000000000001"),
        now,
    });
    s
}

/// Free pressed on the picture, and the core refused it.
pub fn files_big_free_refused() -> Scene {
    let mut s = files_big_picture();
    let mut e = testkit::example("error.stale");
    e["error"]["code"] = "wrong_state".into();
    e["error"]["message"] = rules::project_presence::UNSENT_NOT_FREED.into();
    e["current"] = Value::Null;
    s.files.lock().unwrap().presence = Some((400, e));
    let now = s.now;
    s.send(Msg::PresenceAct {
        project: api::ProjectId::new(PROJECT),
        file: api::ProjectFileId::new("f11e0000-0000-4000-8000-000000000001"),
        action: rules::project_presence::PresenceAction::Free,
        now,
    });
    s
}

/// The same files from an older core, which sends no `stored`.
pub fn files_big_old_core() -> Scene {
    let mut files = big_files();
    for f in &mut files {
        f.as_object_mut().unwrap().remove("stored");
    }
    files_with(vec![project("ok")], files, true)
}

/// Settings, with "Auto-download project files up to".
pub fn settings_fetch() -> Scene {
    let mut s = now();
    s.send(Msg::StartAtLoginRead {
        on: Ok(false),
        write_error: None,
    });
    let now = s.now;
    s.send(Msg::Show {
        section: Section::Settings,
        now,
    });
    s
}

/// Files with no project yet.
pub fn files_empty() -> Scene {
    files_with(Vec::new(), Vec::new(), false)
}

/// Every file up to date.
pub fn files_up_to_date() -> Scene {
    files_with(vec![project("ok")], synced_files(), false)
}

/// Three files waiting to send, one newer version coming; the project opened.
pub fn files_waiting() -> Scene {
    let mut p = project("ok");
    p["counts"]["pending"] = 3.into();
    p["counts"]["incoming"] = 1.into();
    let mut files = synced_files();
    files.push(file(10, "notes/standup.md", "pending", 1));
    files.push(file(11, "notes/rollout-v2.md", "pending", 2));
    files.push(file(12, "scripts/seed.sh", "pending", 2));
    files.push(file(13, "design/colours.md", "incoming", 4));
    files_with(vec![p], files, true)
}

/// A project that lives on this computer only.
pub fn files_only_here() -> Scene {
    let p = machine_project();
    let files = synced_files()
        .into_iter()
        .map(|mut f| {
            f["word"] = "only_here".into();
            f
        })
        .collect();
    files_with(vec![p], files, true)
}

/// Two versions of a file were kept.
pub fn files_conflict() -> Scene {
    let mut p = project("ok");
    p["counts"]["conflicts"] = 1.into();
    let mut files = synced_files();
    files[0]["word"] = "conflict".into();
    let mut copy = file(20, "", "synced", 1);
    copy["path"] = rules::project_file::conflict_path(
        "notes/rollout.md",
        &machine_name(),
        Millis(copy["changed_at"].as_i64().unwrap()),
        |_| false,
    )
    .into();
    copy["conflict_of"] = "notes/rollout.md".into();
    files.push(copy);
    files_with(vec![p], files, false)
}

/// A file with a secret stays here.
pub fn files_held_back() -> Scene {
    let mut p = project("ok");
    p["counts"]["held_back"] = 1.into();
    let mut files = synced_files();
    files[2]["word"] = "held_back".into();
    files[2]["held"] = "secret".into();
    files[2]["secret"] = "an AWS access key".into();
    files_with(vec![p], files, false)
}

/// The team server refused a file: the project is full.
pub fn files_refused() -> Scene {
    let mut p = project("ok");
    p["counts"]["refused"] = 1.into();
    let mut files = synced_files();
    let mut f = file(30, "budget.xlsx", "refused", 5);
    f["refused"] = testkit::example("local.project_files")["files"][5]["refused"].clone();
    files.push(f);
    files_with(vec![p], files, false)
}

/// The project's folder isn't where it was.
pub fn files_folder_missing() -> Scene {
    files_with(vec![project("missing")], synced_files(), false)
}

/// Most files of the folder are gone at once.
pub fn files_many_missing() -> Scene {
    let mut p = project("many_missing");
    p["counts"]["files"] = 40.into();
    p["missing"] = json!({"count": 31, "paths": ["notes/rollout.md", "notes/ideas.md", "scripts/deploy.sh", "design/logo.md", "README.md"]});
    files_with(vec![p], synced_files(), false)
}

/// How many files of [`files_open_many_needs`] weren't sent, each with a card of its own.
pub const MANY_NEEDS: usize = 12;

/// An opened project with more cards than the window is high.
pub fn files_open_many_needs() -> Scene {
    let mut p = project("ok");
    p["counts"]["held_back"] = MANY_NEEDS.into();
    let mut files = synced_files();
    for i in 0..MANY_NEEDS {
        let mut f = file(20 + i, &format!("scripts/key-{i:02}.sh"), "held_back", 1);
        f["held"] = "secret".into();
        f["secret"] = "an AWS access key".into();
        files.push(f);
    }
    files_with(vec![p], files, true)
}

/// The core went away: the list stays, dimmed, and the buttons are off.
pub fn files_offline() -> Scene {
    let mut s = files_waiting();
    let now = Millis(s.now.0 + 60_000);
    s.now = now;
    s.send(Msg::Disconnected { now });
    s
}

/// Files made on this computer alone, and the repository has joined a team.
pub fn files_share_offer() -> Scene {
    let mut p = machine_project();
    p["repositories"][0]["home"] = "team".into();
    p["share_to"] = json!({"id": "7ea70000-0000-4000-8000-000000000001", "name": "Acme"});
    files_with(vec![p], synced_files(), false)
}

/// [`files_share_offer`] after the team refused the last share: the offer is back, and says why
/// in one line under its text.
pub fn files_share_refused() -> Scene {
    let mut p = machine_project();
    p["repositories"][0]["home"] = "team".into();
    p["share_to"] = json!({"id": "7ea70000-0000-4000-8000-000000000001", "name": "Acme"});
    p["share_refused"] =
        json!({"code": "name_taken", "message": "Another project of this team has that name."});
    files_with(vec![p], synced_files(), false)
}

/// [`files_share_offer`] after Share with Acme: the offer leaves at once and the share waits for
/// the time to undo it, with the same line as on Sessions ("Sharing shop with Acme · Undo").
pub fn files_sharing() -> Scene {
    let mut s = files_share_offer();
    let action = s
        .model
        .files_props(s.now)
        .needs
        .iter()
        .find_map(|n| n.share.clone().map(|(team, _)| (n.project.clone(), team)))
        .map(|(p, t)| Action::HoldShare(p, t))
        .expect("an offer to share");
    let msg = action.msg(s.now, String::new).expect("a message");
    s.send(msg);
    s
}

/// A file's local history, opened.
pub fn files_history() -> Scene {
    let mut s = files_up_to_date();
    let now = s.now;
    s.send(Msg::OpenProject {
        project: api::ProjectId::new(PROJECT),
        now,
    });
    s.send(Msg::OpenFileHistory {
        project: api::ProjectId::new(PROJECT),
        file: api::ProjectFileId::new("f11e0000-0000-4000-8000-000000000000"),
        now,
    });
    s
}

/// The deleted files of `shop`, as the team server keeps them.
pub fn files_deleted() -> Scene {
    let mut s = files_with(vec![project("ok")], synced_files(), true);
    s.send(Msg::SetFilesViewMode(
        desktop_model::files::FilesViewMode::Deleted,
    ));
    s.send(Msg::AskPurgeFile(api::ProjectFileId::new(
        "de1e0000-0000-4000-8000-000000000000",
    )));
    s
}

/// Two files ticked in `shop`, and the folder `notes` asked to be deleted.
pub fn files_selected() -> Scene {
    let mut s = files_with(vec![project("ok")], synced_files(), true);
    for i in [0, 1] {
        s.send(Msg::ToggleFileSelected(api::ProjectFileId::new(format!(
            "f11e0000-0000-4000-8000-{i:012}"
        ))));
    }
    s.send(Msg::AskDeleteFolder("notes".into()));
    s
}

/// A team file's versions, with "Delete old versions" under them.
pub fn files_versions() -> Scene {
    let mut s = files_history();
    s.send(Msg::SetInspectorTab(
        desktop_model::files::InspectorTab::Versions,
    ));
    s
}

/// A Markdown file opened in the full-screen reader.
pub fn files_fullscreen() -> Scene {
    let mut s = files_up_to_date();
    let now = s.now;
    s.send(Msg::OpenProject {
        project: api::ProjectId::new(PROJECT),
        now,
    });
    s.send(Msg::OpenFileFullScreen {
        project: api::ProjectId::new(PROJECT),
        file: api::ProjectFileId::new("f11e0000-0000-4000-8000-000000000000"),
        now,
    });
    s
}

/// The stopped work, whose session saved its plan.
pub fn work_with_plan() -> Scene {
    let mut files = synced_files();
    files[4]["plan_of"] = STOPPED.into();
    let mut s = files_with(vec![project("ok")], files, false);
    s.send(Msg::OpenWork {
        session: api::SessionId::new(STOPPED),
    });
    s
}

/// Now with a project folder missing: one row on top links to Files.
pub fn now_files_need_you() -> Scene {
    let mut s = files_folder_missing();
    let now = s.now;
    s.send(Msg::Show {
        section: Section::Now,
        now,
    });
    s
}

/// One plan as the core lists it. `work` is the demo session on it (its last digit) and the
/// step it is on; `agents` are the tools that wrote and carried it, the first one first.
fn plan(
    i: usize,
    project: (&str, &str),
    (path, title): (&str, &str),
    steps: (u32, u32, u32),
    work: (Option<u32>, Option<&str>),
    agents: &[&str],
    minutes_ago: i64,
) -> Value {
    let (session, current) = work;
    json!({
        "project": {"id": project.0, "name": project.1},
        "file": format!("f11e0000-0000-4000-8000-{i:012}"),
        "path": path,
        "title": title,
        "visibility": if path.starts_with("personal/") { "personal" } else { "team" },
        "approved": session.map(|_| true),
        "summary": {
            "done": steps.0,
            "in_progress": steps.1,
            "pending": steps.2,
            "dropped": 0,
            "current_step": current
        },
        "session": session.map(|n| format!("5e55a1c0-0000-4000-8000-0000000000a{n}")),
        "agents": agents,
        "changed_at": api::examples::NOW.0 - minutes_ago * 60_000
    })
}

/// Plans on a busy computer: seven plans from three tools and one written by hand, in two
/// projects. The first is the stopped session's plan.
pub fn plans() -> Scene {
    let mut s = files_up_to_date();
    let shop = (PROJECT, "shop");
    let brand = ("9a0e0000-0000-4000-8000-000000000002", "brand");
    let stopped = stopped_plan();
    s.files.lock().unwrap().plans = vec![
        plan(
            5,
            shop,
            (&stopped, "Checkout fails when the cart is empty"),
            (3, 1, 2),
            (Some(1), Some("Wire retry backoff into webhook worker")),
            &["claude-code"],
            4,
        ),
        plan(
            21,
            shop,
            ("plans/coupon-field.md", "Add a coupon field to the cart"),
            (2, 1, 3),
            (Some(3), Some("Validate the code on the server")),
            &["claude-code", "antigravity"],
            1,
        ),
        plan(
            22,
            shop,
            (
                "personal/plans/2026-05-02-speed-up-the-product-search.md",
                "Speed up the product search",
            ),
            (1, 1, 4),
            (Some(4), Some("Add the trigram index")),
            &["claude-code"],
            2,
        ),
        plan(
            23,
            shop,
            ("plans/rename-price-helpers.md", "Rename the price helpers"),
            (4, 0, 1),
            (Some(2), None),
            &["antigravity"],
            31,
        ),
        plan(
            24,
            brand,
            ("plans/tokens-v2.md", "Move the colour tokens to v2"),
            (0, 0, 5),
            (None, None),
            &["codex"],
            190,
        ),
        plan(
            25,
            shop,
            ("plans/q3-rollout.md", "Q3 rollout"),
            (0, 0, 6),
            (None, None),
            &[],
            1500,
        ),
        plan(
            26,
            shop,
            ("plans/stripe-webhook-retries.md", "Stripe webhook retries"),
            (5, 0, 0),
            (None, None),
            &["codex", "claude-code"],
            2900,
        ),
    ];
    let now = s.now;
    s.send(Msg::Show {
        section: Section::Plans,
        now,
    });
    s
}

pub fn project_plans() -> Scene {
    let mut s = plans();
    let now = s.now;
    s.send(Msg::OpenPlanFile {
        project: api::ProjectId::new(PROJECT),
        file: api::ProjectFileId::new("f11e0000-0000-4000-8000-000000000005"),
        now,
    });
    s
}

/// Plans under the tool that wrote each one.
pub fn plans_by_provider() -> Scene {
    let mut s = plans();
    s.send(Msg::SetPlansOrder(
        desktop_model::plans::PlansOrder::ByProvider,
    ));
    s
}

/// Opus at high effort picked for Claude Code's starts.
fn pick_opus_high(s: &mut Scene) {
    s.send(Msg::SetLaunchModel {
        tool: Agent::ClaudeCode,
        model: Some("opus".into()),
    });
    s.send(Msg::SetLaunchEffort {
        tool: Agent::ClaudeCode,
        effort: Some(rules::launch::Effort::High),
    });
}

/// Continue for the quiet Antigravity session, with Claude Code picked and its model and
/// effort chosen.
pub fn continue_with_model() -> Scene {
    let mut s = plans();
    s.send(Msg::OpenWorkHandover {
        session: api::SessionId::new("5e55a1c0-0000-4000-8000-0000000000a2"),
    });
    s.send(Msg::PickTool(Agent::ClaudeCode));
    pick_opus_high(&mut s);
    s
}

/// Continue for the stopped session with Antigravity picked: its model by the name typed, and
/// its effort.
pub fn continue_with_named_model() -> Scene {
    let mut s = continue_picking();
    s.send(Msg::TypeLaunchModel {
        tool: Agent::Antigravity,
        text: "Orchestrator (Neon)".into(),
    });
    s.send(Msg::SetLaunchEffort {
        tool: Agent::Antigravity,
        effort: Some(rules::launch::Effort::High),
    });
    s
}

/// A plan's panel in Projects: Start this plan, with the model and the effort of each
/// provider.
pub fn files_plan_start() -> Scene {
    let mut s = files_up_to_date();
    let now = s.now;
    s.send(Msg::OpenPlanFile {
        project: api::ProjectId::new(PROJECT),
        file: api::ProjectFileId::new("f11e0000-0000-4000-8000-000000000004"),
        now,
    });
    pick_opus_high(&mut s);
    s
}

/// Every scene, by the name its pictures get.
pub fn all() -> Vec<(&'static str, Scene)> {
    vec![
        ("welcome", welcome()),
        ("project-plans", project_plans()),
        ("files-big", files_big()),
        ("files-big-projects", files_big_projects()),
        ("files-big-picture", files_big_picture()),
        ("files-big-video", files_big_video()),
        ("files-big-preview-gone", files_big_preview_gone()),
        ("files-big-free-refused", files_big_free_refused()),
        ("files-big-old-core", files_big_old_core()),
        ("settings-fetch", settings_fetch()),
        ("tools-found", tools_found()),
        ("tools-connected", tools_connected()),
        ("review", review()),
        ("review-denied", review_denied()),
        ("review-changed", review_changed()),
        ("first-steps", first_steps()),
        ("now", now()),
        ("now-team", now_team()),
        ("now-their-turn", now_their_turn()),
        ("now-person", now_person()),
        ("now-pill", now_pill()),
        ("now-cards", now_cards()),
        ("now-wide", now_wide()),
        ("now-wide-mine", now_wide_mine()),
        ("now-ask-review", now_ask_review()),
        ("now-ask-review-refused", now_ask_review_refused()),
        ("now-aside", now_aside()),
        ("now-aside-shown", now_aside_shown()),
        ("now-sharing", now_sharing()),
        ("now-two-versions-plain", now_two_versions_plain()),
        ("now-keeping", now_keeping()),
        ("now-keys", now_keys()),
        ("now-keys-down", now_keys_down()),
        ("now-link-ask", now_link_ask()),
        ("now-link-ask-small", now_link_ask_small()),
        ("now-link-which", now_link_which()),
        ("now-linked", now_linked()),
        ("link-picker", link_picker()),
        ("link-picker-small", link_picker_small()),
        ("link-picker-search", link_picker_search()),
        ("link-picker-no-match", link_picker_no_match()),
        ("link-picker-long", link_picker_long()),
        ("link-picker-earlier", link_picker_earlier()),
        ("link-picker-plan", link_picker_plan()),
        ("now-past-links", now_past_links()),
        ("work-past-links", work_past_links()),
        ("work-teammate-linked", work_teammate_linked()),
        ("history-teammate-linked", history_teammate_linked()),
        ("settings-link-questions", settings_link_questions()),
        ("settings-not-saved", settings_not_saved()),
        ("work-link-ask", work_link_ask()),
        ("work-linked", work_linked()),
        ("work-came-from", work_came_from()),
        ("history-linked", history_linked()),
        ("now-changed", now_changed()),
        ("now-changed-plain", now_changed_plain()),
        ("now-limit-today", now_limit_today()),
        ("now-limit-tomorrow", now_limit_tomorrow()),
        ("now-limit-reset", now_limit_reset()),
        ("now-offline", now_offline()),
        ("now-empty", now_empty()),
        ("history-empty", history_empty()),
        ("now-filter-empty", now_filter_empty()),
        ("work-stopped", work_stopped()),
        ("work-stop-hero", work_stop_hero()),
        ("work-launching", work_launching()),
        ("work-fence-refused", work_fence_refused()),
        ("continue-picking", continue_picking()),
        ("continue-with-model", continue_with_model()),
        ("continue-with-named-model", continue_with_named_model()),
        ("files-plan-start", files_plan_start()),
        ("continue-waiting", continue_waiting()),
        ("continued", continued()),
        ("history", history()),
        ("plans", plans()),
        ("plans-by-provider", plans_by_provider()),
        ("plans-order", plans_order()),
        ("plans-order-narrow", plans_order_narrow()),
        ("plans-order-small", plans_order_small()),
        ("plans-order-states", plans_order_states()),
        ("plans-order-circle", plans_order_circle()),
        ("plans-order-done", plans_order_done()),
        ("plans-order-long", plans_order_long()),
        ("plans-order-menu", plans_order_menu()),
        ("plans-order-menu-long", plans_order_menu_long()),
        ("plans-order-told", plans_order_told()),
        ("plans-order-picker", plans_order_picker()),
        ("plans-order-picker-part", plans_order_picker_part()),
        ("plans-order-picker-person", plans_order_picker_person()),
        ("plans-order-picker-narrow", plans_order_picker_narrow()),
        ("plans-order-picker-long", plans_order_picker_long()),
        ("plans-order-picker-alone", plans_order_picker_alone()),
        ("plans-order-opened", plans_order_opened()),
        ("plans-order-opened-narrow", plans_order_opened_narrow()),
        ("plans-order-opened-menu", plans_order_opened_menu()),
        ("plans-order-opened-picker", plans_order_opened_picker()),
        ("plans-order-shared", plans_order_shared()),
        ("plans-order-not-saved", plans_order_not_saved()),
        (
            "plans-order-not-saved-narrow",
            plans_order_not_saved_narrow(),
        ),
        ("files-empty", files_empty()),
        ("files-up-to-date", files_up_to_date()),
        ("files-waiting", files_waiting()),
        ("files-only-here", files_only_here()),
        ("files-conflict", files_conflict()),
        ("files-held-back", files_held_back()),
        ("files-refused", files_refused()),
        ("files-folder-missing", files_folder_missing()),
        ("files-many-missing", files_many_missing()),
        ("files-offline", files_offline()),
        ("files-open-many-needs", files_open_many_needs()),
        ("files-share-offer", files_share_offer()),
        ("files-sharing", files_sharing()),
        ("files-share-refused", files_share_refused()),
        ("files-history", files_history()),
        ("files-fullscreen", files_fullscreen()),
        ("work-with-plan", work_with_plan()),
        ("now-files-need-you", now_files_need_you()),
        ("new-plan-modal", new_plan_modal()),
        ("projects-multi", projects_multi()),
        ("new-project-modal", new_project_modal()),
        ("settings-repositories", settings_repositories()),
        ("settings-share-refused", settings_share_refused()),
        ("move-team-has-it", move_team_has_it()),
        ("move-list", move_list()),
        ("move-sent", move_sent()),
        ("move-moving", move_moving()),
        ("move-first-run", move_first_run()),
        ("move-settings-choice", move_settings_choice()),
        ("move-trial", move_trial()),
        ("move-cloud-ended", move_cloud_ended()),
        ("people-list", people_list()),
        ("people-member", people_member()),
        ("people-link-made", people_link_made()),
    ]
}

/// Ana, signed in, in two teams.
pub fn ana_signed_in() -> api::local::AccountAnswer {
    let mut me: api::requests::MeAnswer = serde_json::from_value(testkit::example("me")).unwrap();
    // The example has the team and a workspace; the scene builds its own two from the first.
    me.teams.truncate(1);
    me.person.name = "Ana".into();
    me.teams[0].is_personal = true;
    me.teams[0].name = "Ana's Workspace".into();
    let mut lab = me.teams[0].clone();
    lab.id = api::TeamId::new("7ea70000-0000-4000-8000-000000000002");
    lab.name = "Acme".into();
    lab.is_personal = false;
    lab.role = rules::people::Role::Member.into();
    me.teams.push(lab);
    api::local::AccountAnswer::SignedIn {
        server: "https://sync.example.com".into(),
        me,
    }
}

/// Settings (General) after the person said no to notifications: a stop still needs them.
pub fn settings_notifications_off() -> Scene {
    let mut s = settings_update(Ok(None));
    let mut asked = Vec::new();
    s.model.ask_notifications(&mut asked);
    assert_eq!(asked, [Out::AskNotifications]);
    s.send(Msg::NotificationAccess(
        desktop_model::notifications::NotificationAnswer::Denied,
    ));
    s
}

/// Settings (General) with rondun's update in `answer`'s state.
pub fn settings_update(answer: Result<Option<&str>, &str>) -> Scene {
    use desktop_model::updates::{Reach, UpdateState};
    let mut s = now();
    let now = s.now;
    s.send(Msg::Show {
        section: Section::Settings,
        now,
    });
    s.send(Msg::UpdatesReach {
        reach: Reach::CommandAndApp,
        version: "0.1.2".into(),
        now,
    });
    let UpdateState::Checking { generation } = s.model.update.state().clone() else {
        panic!("it checks at start");
    };
    s.send(Msg::UpdateChecked {
        generation,
        answer: answer.map(|v| v.map(str::to_owned)).map_err(str::to_owned),
    });
    s
}

/// Settings (General) in a development build.
pub fn settings_dev_build() -> Scene {
    use desktop_model::updates::Reach;
    let mut s = now();
    let now = s.now;
    s.send(Msg::Show {
        section: Section::Settings,
        now,
    });
    s.send(Msg::UpdatesReach {
        reach: Reach::Nothing(
            "This copy runs from /Users/ana/src/rondun/target/debug, not ~/Applications/rondun.app, so it doesn't update itself.".into(),
        ),
        version: "0.1.2".into(),
        now,
    });
    s
}

/// Settings (General) while an update downloads.
pub fn settings_updating() -> Scene {
    use desktop_model::updates::UpdateState;
    let mut s = settings_update(Ok(Some("0.1.3")));
    s.send(Msg::UpdateNow);
    let UpdateState::Running { generation, .. } = s.model.update.state().clone() else {
        panic!("Update runs");
    };
    s.send(Msg::UpdateStep {
        generation,
        step: rules::update::Update::Downloading {
            version: "0.1.3".into(),
        },
    });
    s
}

/// Settings → Account & Teams on a computer that isn't signed in.
pub fn tools_signed_out() -> Scene {
    let mut s = now();
    let now = s.now;
    s.send(Msg::Show {
        section: Section::Settings,
        now,
    });
    s.send(Msg::SetSettingsTab {
        tab: desktop_model::app::SettingsTab::Account,
        now,
    });
    s
}

/// Sign in pressed in Settings → Account: the code is shown while waiting.
pub fn tools_sign_in_waiting() -> Scene {
    let mut s = tools_signed_out();
    let out = s.model.update(Msg::AskSignIn);
    let Some(Out::SignIn { attempt }) = out.first() else {
        panic!("Sign in runs the command: {out:?}");
    };
    s.send(Msg::SignInCode {
        attempt: *attempt,
        code: "WDJB-MJHT".into(),
        url: "https://app.rondun.com/device?code=WDJB-MJHT".into(),
    });
    s
}

/// Settings → Account & Teams signed in as Ana.
pub fn tools_signed_in() -> Scene {
    let mut s = now();
    s.account = ana_signed_in();
    let now = s.now;
    s.send(Msg::Show {
        section: Section::Settings,
        now,
    });
    s.send(Msg::SetSettingsTab {
        tab: desktop_model::app::SettingsTab::Account,
        now,
    });
    s
}

/// Add repo modal opened from Projects.
pub fn add_repo_modal() -> Scene {
    let mut s = files_repos_tab();
    let now = s.now;
    s.send(Msg::SetRepoPicker(Some(
        desktop_model::files::RepoPicker::Local,
    )));
    s.send(Msg::OpenAddRepoForProject {
        project: api::ProjectId::new(PROJECT),
        now,
    });
    s
}

/// Session Detail opened on the Project files tab.
pub fn work_project_files() -> Scene {
    let mut s = work_with_plan();
    s.send(Msg::SetWorkTab(desktop_model::work::WorkTab::Files));
    s
}

/// Onboarding Step 3 (Try it handover preview).
pub fn welcome_try_it() -> Scene {
    let mut s = welcome();
    let now = s.now;
    s.send(Msg::SetOnboardingStep {
        step: desktop_model::app::OnboardingStep::TryIt,
        now,
    });
    s
}

/// Floating Workspace Popover open over Sessions (signed in with Personal + Team workspaces).
pub fn team_popover() -> Scene {
    let mut s = tools_signed_in();
    let now = s.now;
    s.send(Msg::Show {
        section: Section::Now,
        now,
    });
    s.send(Msg::ToggleTeamMenu);
    s
}

/// Project Detail opened on the Repositories sub-tab (Option C).
pub fn files_repos_tab() -> Scene {
    let mut s = files_waiting();
    s.send(Msg::SetProjectTab(
        desktop_model::files::ProjectTab::Repositories,
    ));
    s
}

/// Start a Plan modal opened over an open project with prefilled title and steps.
pub fn new_plan_modal() -> Scene {
    let mut s = files_waiting();
    let now = s.now;
    s.send(Msg::OpenNewPlan {
        project: Some(api::ProjectId::new(PROJECT)),
        title: Some("Add Stripe webhook retries".into()),
        now,
    });
    s.send(Msg::SetNewPlanSteps(
        "Verify Stripe webhook signature\nAdd exponential backoff queue for failed deliveries\nWrite integration tests for retry exhaustion"
            .into(),
    ));
    s
}

fn multi_projects_data() -> (Vec<Value>, Vec<Value>) {
    let mut team_proj = project("ok");
    team_proj["project"] = json!({"id": PROJECT, "name": "hushrun"});
    team_proj["team"] = "7ea70000-0000-4000-8000-000000000002".into();
    team_proj["counts"]["files"] = 4.into();
    team_proj["repositories"] = json!([
        {"id": REPO, "name": "hushrun", "home": "team"},
        {"id": "2e900000-0000-4000-8000-000000000002", "name": "cloud", "home": "team"}
    ]);
    team_proj["repository_details"] = json!([
        {
            "id": REPO,
            "name": "hushrun",
            "home": "team",
            "is_git": true,
            "remote": "github.com/acme/hushrun",
            "checkouts": ["/Users/ana/Code/hushrun", "/Users/ana/Code/hushrun/wt/ci"],
            "cloud_agents": ["claude-code", "codex"]
        },
        {
            "id": "2e900000-0000-4000-8000-000000000002",
            "name": "cloud",
            "home": "team",
            "is_git": true,
            "remote": "github.com/acme/cloud",
            "checkouts": ["/Users/ana/Code/cloud"],
            "cloud_agents": []
        }
    ]);

    let mut local_rondun = machine_project();
    local_rondun["project"] =
        json!({"id": "9a0e0000-0000-4000-8000-000000000002", "name": "rondun"});
    local_rondun["folder"] = "/Users/ana/rondun/projects/rondun".into();
    local_rondun["counts"]["files"] = 3.into();
    local_rondun["shortcuts"] = json!([]);
    local_rondun["repositories"] = json!([{"id": "2e900000-0000-4000-8000-000000000003", "name": "rondun", "home": "machine"}]);

    let mut local_server = machine_project();
    local_server["project"] =
        json!({"id": "9a0e0000-0000-4000-8000-000000000003", "name": "rondun-server"});
    local_server["folder"] = "/Users/ana/rondun/projects/rondun-server".into();
    local_server["counts"]["files"] = 0.into();
    local_server["shortcuts"] = json!([]);
    local_server["repositories"] = json!([
        {"id": "2e900000-0000-4000-8000-000000000004", "name": "rondun-server", "home": "machine"}
    ]);

    let mut local_lignun = machine_project();
    local_lignun["project"] =
        json!({"id": "9a0e0000-0000-4000-8000-000000000004", "name": "lignun"});
    local_lignun["folder"] = "/Users/ana/rondun/projects/lignun".into();
    local_lignun["counts"]["files"] = 1.into();
    local_lignun["shortcuts"] = json!([]);
    local_lignun["repositories"] = json!([{"id": "2e900000-0000-4000-8000-000000000005", "name": "lignun", "home": "machine"}]);

    let repos = vec![
        json!({
            "folder": "/Users/ana/Code/hushrun",
            "is_git": true,
            "remote": "github.com/acme/hushrun",
            "checkouts": ["/Users/ana/Code/hushrun", "/Users/ana/Code/hushrun/wt/ci"],
            "team": "7ea70000-0000-4000-8000-000000000002",
            "repository": {"id": REPO, "name": "hushrun", "home": "team"}
        }),
        json!({
            "folder": "/Users/ana/Code/rondun",
            "is_git": true,
            "remote": "github.com/acme/rondun",
            "checkouts": ["/Users/ana/Code/rondun", "/Users/ana/Code/rondun/wt/desktop"],
            "repository": {"id": "2e900000-0000-4000-8000-000000000003", "name": "rondun", "home": "machine"}
        }),
        json!({
            "folder": "/Users/ana/Code/lignun",
            "is_git": true,
            "remote": "github.com/acme/lignun",
            "checkouts": ["/Users/ana/Code/lignun"],
            "repository": {"id": "2e900000-0000-4000-8000-000000000005", "name": "lignun", "home": "machine"}
        }),
        json!({
            "folder": "/Users/ana/Documents/lignun-notes",
            "is_git": false,
            "checkouts": ["/Users/ana/Documents/lignun-notes"],
            "repository": {"id": "2e900000-0000-4000-8000-000000000006", "name": "lignun-notes", "home": "machine"}
        }),
    ];

    (
        vec![team_proj, local_rondun, local_server, local_lignun],
        repos,
    )
}

/// Projects Hub with both a Team workspace project, multiple Local projects, and an unlinked repo.
pub fn projects_multi() -> Scene {
    let (projects, repos) = multi_projects_data();
    let mut s = now();
    s.account = ana_signed_in();
    {
        let mut f = s.files.lock().unwrap();
        f.projects = projects;
        f.lists = vec![(PROJECT.into(), synced_files())];
        f.repositories = Some(repos);
    }
    let now = s.now;
    s.send(Msg::Show {
        section: Section::Settings,
        now,
    });
    s.send(Msg::SetSettingsTab {
        tab: desktop_model::app::SettingsTab::Account,
        now,
    });
    s.send(Msg::OpenSettingsRepositories { now });
    s.send(Msg::Show {
        section: Section::Files,
        now,
    });
    s
}

/// Native + New project modal with tracked repos and workspace team picker.
pub fn new_project_modal() -> Scene {
    let mut s = projects_multi();
    s.send(Msg::OpenNewProject);
    s.send(Msg::SetNewProjectName("mobile-app".into()));
    s.send(Msg::ToggleNewProjectRepo(api::RepositoryId::new(
        "2e900000-0000-4000-8000-000000000006",
    )));
    s
}

/// Dedicated Settings -> Repositories tab showing tracked git & folder repos.
pub fn settings_repositories() -> Scene {
    let mut s = projects_multi();
    let now = s.now;
    s.send(Msg::OpenSettingsRepositories { now });
    s
}

/// Ana in five teams: her workspace, Acme and three more.
pub fn ana_in_five_teams() -> api::local::AccountAnswer {
    let api::local::AccountAnswer::SignedIn { server, mut me } = ana_signed_in() else {
        unreachable!("signed in")
    };
    let acme = me.teams[1].clone();
    for (i, name) in ["Design guild", "Mobile", "Platform infrastructure"]
        .into_iter()
        .enumerate()
    {
        let mut t = acme.clone();
        t.id = api::TeamId::new(format!("7ea70000-0000-4000-8000-00000000001{i}"));
        t.name = name.into();
        me.teams.push(t);
    }
    api::local::AccountAnswer::SignedIn { server, me }
}

/// Settings → Repositories with Ana in five teams: a repository only on this computer offers
/// each team (the buttons wrap), and the one whose join Acme refused says why under them.
pub fn settings_share_refused() -> Scene {
    let (projects, mut repos) = multi_projects_data();
    repos[1]["refused"] = json!({
        "code": "not_allowed",
        "message": "Only an owner of Acme adds a repository."
    });
    let mut s = now();
    s.account = ana_in_five_teams();
    {
        let mut f = s.files.lock().unwrap();
        f.projects = projects;
        f.lists = vec![(PROJECT.into(), synced_files())];
        f.repositories = Some(repos);
    }
    let now = s.now;
    s.send(Msg::Show {
        section: Section::Settings,
        now,
    });
    s.send(Msg::SetSettingsTab {
        tab: desktop_model::app::SettingsTab::Account,
        now,
    });
    s.send(Msg::OpenSettingsRepositories { now });
    s
}

/// Stopped session opened on Plan tab showing the prominent Hero Stopped Callout Card.
pub fn work_stop_hero() -> Scene {
    let mut s = work_with_plan();
    s.send(Msg::SetWorkTab(desktop_model::work::WorkTab::Plan));
    s
}

/// Handover launched locally into a fresh fenced worktree, waiting for the new provider to start.
pub fn work_launching() -> Scene {
    let mut s = continue_picking();
    let now = s.now;
    s.send(Msg::StartLocalContinue { now });
    s.send(Msg::TerminalOpened);
    s
}

/// Handover refused by the kernel fence probe, showing the plain reason and manual `--print` fallback.
pub fn work_fence_refused() -> Scene {
    let mut s = continue_picking();
    {
        let mut f = s.files.lock().unwrap();
        f.continue_start = Some((
            409,
            json!({
                "error": {
                    "code": "not_allowed",
                    "message": "The fence probe could not isolate Antigravity on this computer."
                },
                "current": {
                    "about": "fence",
                    "support": "refused",
                    "refusal": "probe_failed",
                    "checked_at": api::examples::NOW.0
                }
            }),
        ));
    }
    let now = s.now;
    s.send(Msg::StartLocalContinue { now });
    s
}

/// Now with a session the core warned about: the same test failed 3 times.
pub fn now_loop_warning() -> Scene {
    let mut s = now();
    let id = s
        .core
        .board()
        .sessions
        .iter()
        .find(|v| v.word.known() == Some(SessionWord::Working))
        .map(|v| v.id.as_str().to_owned())
        .expect("a working session");
    s.core.set_loop(
        &id,
        rules::ledger::LoopState::Warned,
        Some(rules::ledger::LoopSignal::SameTestFailing),
    );
    s.feed(api::feed::FeedKind::Session, &id);
    s
}

// ---- Repositories that move to the cloud and to a team ----

/// Acme in [`ana_signed_in`].
pub const ACME_TEAM: &str = "7ea70000-0000-4000-8000-000000000002";
/// Ana's own workspace in [`ana_signed_in`].
pub const ANA_WORKSPACE: &str = "7ea40000-0000-4000-8000-000000000001";
/// `notes`, in Ana's workspace.
pub const NOTES_REPO: &str = "2e900000-0000-4000-8000-000000000007";
/// `lignun`, only on this computer.
pub const LIGNUN_REPO: &str = "2e900000-0000-4000-8000-000000000005";

/// The repositories of [`projects_multi`], and `notes` in Ana's workspace.
fn move_repositories() -> (Vec<Value>, Vec<Value>) {
    let (projects, mut repos) = multi_projects_data();
    repos.push(json!({
        "folder": "/Users/ana/Code/notes",
        "is_git": true,
        "remote": "github.com/ana/notes",
        "checkouts": ["/Users/ana/Code/notes"],
        "team": ANA_WORKSPACE,
        "repository": {"id": NOTES_REPO, "name": "notes", "home": "team", "team": ANA_WORKSPACE}
    }));
    (projects, repos)
}

/// Acme's own copy of `lignun`, as the core says it.
fn acme_has_lignun() -> Value {
    json!({
        "repository": {
            "id": "2e900000-0000-4000-8000-0000000000a5",
            "name": "lignun",
            "home": "team",
            "team": ACME_TEAM
        },
        "root_key": "github:lignun",
        "team": ACME_TEAM,
        "team_name": "Acme"
    })
}

/// Ana signed in as `account`, with `repos`, on `section`.
fn moves_with(
    account: api::local::AccountAnswer,
    projects: Vec<Value>,
    repos: Vec<Value>,
    section: Section,
) -> Scene {
    let mut s = now();
    s.account = account;
    {
        let mut f = s.files.lock().unwrap();
        f.projects = projects;
        f.lists = vec![(PROJECT.into(), synced_files())];
        f.repositories = Some(repos);
    }
    let now = s.now;
    s.read_account();
    s.send(Msg::Show {
        section: Section::Settings,
        now,
    });
    s.send(Msg::OpenSettingsRepositories { now });
    s.send(Msg::Show { section, now });
    s
}

/// Sessions with "Work on it in Acme?": Acme has `lignun` already.
pub fn move_team_has_it() -> Scene {
    let (projects, mut repos) = move_repositories();
    repos[2]["team_copy"] = acme_has_lignun();
    moves_with(ana_signed_in(), projects, repos, Section::Now)
}

/// Projects, "Move to a team" pressed: every repository that can move, ticked, for Acme.
pub fn move_list() -> Scene {
    let (projects, repos) = move_repositories();
    let mut s = moves_with(ana_signed_in(), projects, repos, Section::Files);
    s.send(Msg::OpenMoveList);
    s
}

/// The move sent once its undo ran out: Acme had `lignun` already, so that one was refused,
/// with its team's copy offered.
pub fn move_sent() -> Scene {
    let mut s = move_list();
    s.files.lock().unwrap().join_all = Some(json!({
        "server_time": api::examples::NOW.0,
        "results": [
            {"repository": "2e900000-0000-4000-8000-000000000003", "outcome": "joining"},
            {
                "repository": LIGNUN_REPO,
                "outcome": "refused",
                "refused": {
                    "code": "wrong_state",
                    "message": "Acme has this repository already. Use the team's copy; your past sessions stay in your workspace."
                },
                "team_copy": acme_has_lignun()
            },
            {"repository": "2e900000-0000-4000-8000-000000000006", "outcome": "joining"},
            {"repository": NOTES_REPO, "outcome": "moving"}
        ]
    }));
    let now = s.now;
    s.send(Msg::HoldMove { now });
    s.send(Msg::Tick {
        now: Millis(now.0 + desktop_model::undo::UNDO_FOR.0),
    });
    s
}

/// Settings, Repositories: `notes` on its way from Ana's workspace to Acme.
pub fn move_moving() -> Scene {
    let (projects, mut repos) = move_repositories();
    repos[4]["moving_to"] = ACME_TEAM.into();
    // First, so the picture shows it.
    repos.rotate_right(1);
    moves_with(ana_signed_in(), projects, repos, Section::Settings)
}

/// First run shows the storage preference with providers.
pub fn move_first_run() -> Scene {
    let mut s = welcome();
    s.account = ana_signed_in();
    s.read_account();
    let now = s.now;
    s.send(Msg::SetOnboardingStep {
        step: desktop_model::app::OnboardingStep::Providers,
        now,
    });
    s
}

/// Settings, General, signed in: where new repositories go.
pub fn move_settings_choice() -> Scene {
    let mut s = now();
    s.account = ana_signed_in();
    s.read_account();
    let now = s.now;
    s.send(Msg::Show {
        section: Section::Settings,
        now,
    });
    s
}

/// Settings, Account: the days left in the trial.
pub fn move_trial() -> Scene {
    let mut s = move_settings_choice();
    let now = s.now;
    s.send(Msg::SetSettingsTab {
        tab: desktop_model::app::SettingsTab::Account,
        now,
    });
    s
}

/// Settings, Repositories: Acme's cloud ended, so its repository says so.
pub fn move_cloud_ended() -> Scene {
    let api::local::AccountAnswer::SignedIn { server, mut me } = ana_signed_in() else {
        unreachable!("signed in")
    };
    me.teams[1].cloud = Some(serde_json::from_value(testkit::example("cloud.ended")).unwrap());
    let (projects, repos) = move_repositories();
    moves_with(
        api::local::AccountAnswer::SignedIn { server, me },
        projects,
        repos,
        Section::Settings,
    )
}

// ---- People ----

fn person(n: u8, name: &str) -> api::PersonRef {
    api::PersonRef {
        id: api::UserId::new(format!("a0a00000-0000-4000-8000-0000000000{n:02}")),
        name: name.into(),
    }
}

fn reader(role: rules::people::Role) -> rules::actions::Actor {
    rules::actions::Actor {
        surface: rules::actions::Surface::App,
        role: Some(role),
        is_holders_person: false,
        is_sender: false,
    }
}

/// An open invitation: by email to `email` when given, sent `sent_ago` before now, its mail in
/// `mail`; or a link.
pub fn invitation_view(
    n: u8,
    email: Option<&str>,
    sent_ago: Millis,
    mail: rules::email::MailState,
    role: rules::people::Role,
    read_by: rules::people::Role,
) -> api::views::InvitationView {
    let now = Millis(api::examples::NOW.0);
    let sent_at = email.map(|_| now - sent_ago);
    let facts = rules::actions::InvitationFacts {
        status: rules::people::InvitationStatus::Open,
        is_email: email.is_some(),
        sent_count: i32::from(email.is_some()),
        last_sent_at: sent_at,
        expires_at: now + rules::people::INVITATION_LIFETIME - sent_ago,
        now,
        email: rules::email::EmailService::On,
    };
    api::views::InvitationView {
        id: api::InvitationId::new(format!("1a710000-0000-4000-8000-0000000000{n:02}")),
        role: role.into(),
        status: rules::people::InvitationStatus::Open.into(),
        expires_at: facts.expires_at.into(),
        secret: None,
        email_display: email.map(str::to_owned),
        sent_at: sent_at.map(Into::into),
        sent_count: facts.sent_count,
        resend_after: rules::people::invitation_resend_after(sent_at).map(Into::into),
        mail: email.map(|_| mail.into()),
        invited_by: Some(person(1, "Ana")),
        opened_at: None,
        accepted_by: None,
        actions: api::views::action_views(rules::actions::invitation_actions(
            &facts,
            &reader(read_by),
        )),
    }
}

/// Acme's people as the server answers the desktop app, read by Ana as `role`.
pub fn members_answer(
    role: rules::people::Role,
    personal: bool,
    invitations: Vec<api::views::InvitationView>,
) -> Value {
    use rules::people::Role;
    let member = |p: api::PersonRef, r: Role| api::views::MemberView {
        email_display: Some(format!(
            "{}@example.com",
            p.name.split_whitespace().next().unwrap().to_lowercase()
        )),
        person: p,
        role: r.into(),
        actions: api::views::action_views(rules::actions::member_actions(
            rules::people::MembershipFacts {
                actor_role: Some(role),
                actor_is_target: false,
                target_role: r,
                owners: 1,
            },
            rules::actions::Surface::App,
        )),
    };
    let members = if personal {
        vec![member(person(1, "Ana"), Role::Owner)]
    } else {
        vec![
            member(person(1, "Ana"), role),
            member(person(2, "Ben"), Role::Admin),
            member(person(3, "Chloe"), Role::Member),
            member(
                person(4, "Dmitri Alexandrovich Volkonsky-Brandt"),
                Role::Member,
            ),
        ]
    };
    serde_json::to_value(api::requests::MembersAnswer {
        server_time: api::examples::NOW,
        members,
        machines: Vec::new(),
        invitations,
        actions: api::views::action_views(rules::actions::team_actions(
            &reader(role),
            rules::actions::TeamFacts {
                is_personal: personal,
                email: rules::email::EmailService::On,
            },
        )),
    })
    .unwrap()
}

/// Ana, signed in, an owner of Acme.
fn ana_owner() -> api::local::AccountAnswer {
    let api::local::AccountAnswer::SignedIn { server, mut me } = ana_signed_in() else {
        unreachable!("signed in")
    };
    me.person = person(1, "Ana");
    me.teams[1].role = rules::people::Role::Owner.into();
    api::local::AccountAnswer::SignedIn { server, me }
}

/// Acme's People screen, opened from Settings, the server answering `members`.
fn people_with(members: Option<Value>) -> Scene {
    people_of(ACME_TEAM, members)
}

/// A team's People screen, opened from Settings.
fn people_of(team: &str, members: Option<Value>) -> Scene {
    let mut s = now();
    s.account = ana_owner();
    s.files.lock().unwrap().members = members;
    let now = s.now;
    s.send(Msg::Show {
        section: Section::Settings,
        now,
    });
    s.send(Msg::SetSettingsTab {
        tab: desktop_model::app::SettingsTab::Account,
        now,
    });
    s.send(Msg::OpenPeople {
        team: api::TeamId::new(team),
        now,
    });
    s
}

/// The invitations of a team: one being sent, a sent one opened 10 minutes ago, one sent two
/// minutes ago (Send again waits), one whose email couldn't be sent, and a link.
fn acme_invitations(read_by: rules::people::Role) -> Vec<api::views::InvitationView> {
    use rules::email::MailState;
    use rules::people::Role;
    let mut list = vec![
        invitation_view(
            5,
            Some("hana@example.com"),
            Millis(0),
            MailState::Pending,
            Role::Member,
            read_by,
        ),
        invitation_view(
            1,
            Some("erin@example.com"),
            Millis::minutes(30),
            MailState::Sent,
            Role::Member,
            read_by,
        ),
        invitation_view(
            2,
            Some("farid.al-hashimi@contractors.example.com"),
            Millis::minutes(2),
            MailState::Sent,
            Role::Admin,
            read_by,
        ),
        invitation_view(
            3,
            Some("gus@example.org"),
            Millis::minutes(90),
            MailState::Failed,
            Role::Member,
            read_by,
        ),
        invitation_view(
            4,
            None,
            Millis::minutes(60 * 24),
            MailState::Sent,
            Role::Member,
            read_by,
        ),
    ];
    list[1].opened_at = Some((Millis(api::examples::NOW.0) - Millis::minutes(10)).into());
    list
}

/// People, waiting for the team server's first answer.
pub fn people_loading() -> Scene {
    let mut s = people_with(None);
    let now = s.now;
    s.send(Msg::Back);
    // Opened, and its read not answered yet.
    let _ = s.model.update(Msg::OpenPeople {
        team: api::TeamId::new(ACME_TEAM),
        now,
    });
    s
}

/// People of a team Ana owns: members, open invitations, invite by email and by link.
pub fn people_list() -> Scene {
    people_with(Some(members_answer(
        rules::people::Role::Owner,
        false,
        acme_invitations(rules::people::Role::Owner),
    )))
}

/// People of a team with no open invitation.
pub fn people_empty() -> Scene {
    let mut team = members_answer(rules::people::Role::Owner, false, vec![]);
    team["members"].as_array_mut().unwrap().truncate(1);
    team["members"][0]["email_display"] = Value::Null;
    people_with(Some(team))
}

/// People of a team Ana is a member of: every write is refused, with the server's reasons.
pub fn people_member() -> Scene {
    people_with(Some(members_answer(
        rules::people::Role::Member,
        false,
        acme_invitations(rules::people::Role::Member),
    )))
}

/// People of Ana's own workspace: nobody else can be in it.
pub fn people_personal() -> Scene {
    let api::local::AccountAnswer::SignedIn { me, .. } = ana_owner() else {
        unreachable!("signed in")
    };
    let own = me.teams[0].id.as_str().to_owned();
    people_of(
        &own,
        Some(members_answer(rules::people::Role::Owner, true, vec![])),
    )
}

/// An older team server: it lists no `invite_by_email`, so only a link is offered.
pub fn people_old_server() -> Scene {
    let mut m = members_answer(rules::people::Role::Owner, false, vec![]);
    m["actions"] = json!([{"action": "invite", "allowed": true}]);
    people_with(Some(m))
}

/// The members read failed.
pub fn people_failed() -> Scene {
    let mut s = people_loading();
    let read = s.model.people.as_ref().unwrap().list.generation();
    let now = s.now;
    let body = serde_json::to_value(api::ErrorBody::from_refusal(
        &rules::Refusal::with_message(
            rules::Code::NoAnswer,
            "The team server didn't answer: connection refused",
        ),
        None,
    ))
    .unwrap();
    s.send(Msg::Answer {
        id: read,
        status: 503,
        body,
        now,
    });
    s
}

/// A link invitation just made: shown once, with Copy.
pub fn people_link_made() -> Scene {
    let mut made = invitation_view(
        7,
        None,
        Millis(0),
        rules::email::MailState::Sent,
        rules::people::Role::Member,
        rules::people::Role::Owner,
    );
    let mut answer = serde_json::to_value(&made).unwrap();
    answer["secret"] = "pXk2vQ9mWc4tLr7sYb1nHd8fGj3aZe6u".into();
    answer["server_time"] = api::examples::NOW.0.into();
    made.secret = None;
    let mut s = people_list();
    {
        let mut f = s.files.lock().unwrap();
        f.invitation_write = Some((201, answer));
        let mut inv = acme_invitations(rules::people::Role::Owner);
        inv.insert(0, made);
        f.members_after = Some(members_answer(rules::people::Role::Owner, false, inv));
    }
    let now = s.now;
    s.send(Msg::CreateInvitationLink {
        id: api::InvitationId::new("1a710000-0000-4000-8000-000000000007"),
        now,
    });
    s
}

/// Invite by email refused for the day: the server's sentence, the address kept, the button
/// held for the wait.
pub fn people_rate_limited() -> Scene {
    let mut s = people_list();
    let now = s.now;
    let (r, wait) = rules::limit::refusal(rules::limit::RateKind::InvitationsPerTeamDay, now);
    let body = serde_json::to_value(api::ErrorBody::from_refusal(&r, None).with_retry_after(wait))
        .unwrap();
    s.files.lock().unwrap().invitation_write = Some((429, body));
    s.send(Msg::SetPeopleEmail("hana@example.com".into()));
    s.send(Msg::InviteByEmail {
        id: api::InvitationId::new("1a710000-0000-4000-8000-000000000008"),
        now,
    });
    s
}

/// Revoke refused: another admin revoked it first. The list is read again and says so.
pub fn people_revoke_conflict() -> Scene {
    let mut s = people_list();
    let mut gone = acme_invitations(rules::people::Role::Owner);
    let mut revoked = gone.remove(1);
    revoked.status = rules::people::InvitationStatus::Revoked.into();
    let body = serde_json::to_value(api::ErrorBody::from_refusal(
        &rules::Refusal::new(rules::Code::WrongState),
        Some(api::Current::Invitation(revoked)),
    ))
    .unwrap();
    {
        let mut f = s.files.lock().unwrap();
        f.invitation_write = Some((409, body));
        f.members_after = Some(members_answer(rules::people::Role::Owner, false, gone));
    }
    let now = s.now;
    s.send(Msg::RevokeInvitation {
        invitation: api::InvitationId::new("1a710000-0000-4000-8000-000000000001"),
        now,
    });
    s
}

/// Revoke refused: Erin accepted it a moment before. Her row leaves the list at once, and the
/// server's sentence is said once, with the list read after it, which lists only open
/// invitations.
pub fn people_accepted_conflict() -> Scene {
    let mut s = people_list();
    let mut after = acme_invitations(rules::people::Role::Owner);
    let mut accepted = after.remove(1);
    accepted.status = rules::people::InvitationStatus::Accepted.into();
    accepted.accepted_by = Some(person(5, "Erin"));
    accepted.actions = Vec::new();
    let refused = rules::people::invitation_refusal(
        rules::Refusal::new(rules::Code::WrongState),
        rules::people::InvitationStatus::Accepted,
        Some("Erin"),
        rules::people::InvitationReader::Admin,
    );
    let body = serde_json::to_value(api::ErrorBody::from_refusal(
        &refused,
        Some(api::Current::Invitation(accepted)),
    ))
    .unwrap();
    {
        let mut f = s.files.lock().unwrap();
        f.invitation_write = Some((409, body));
        f.members_after = Some(members_answer(rules::people::Role::Owner, false, after));
    }
    let now = s.now;
    s.send(Msg::RevokeInvitation {
        invitation: api::InvitationId::new("1a710000-0000-4000-8000-000000000001"),
        now,
    });
    s
}

/// The team menu in All workspaces, Ana an owner of Acme and an admin of Lab: "Invite people…"
/// asked which team.
pub fn team_menu_choose() -> Scene {
    let mut s = now();
    let api::local::AccountAnswer::SignedIn { server, mut me } = ana_owner() else {
        unreachable!("signed in")
    };
    let mut lab = me.teams[1].clone();
    lab.id = api::TeamId::new("7ea70000-0000-4000-8000-000000000003");
    lab.name = "Lab".into();
    lab.role = rules::people::Role::Admin.into();
    lab.repositories = Vec::new();
    me.teams.push(lab);
    s.account = api::local::AccountAnswer::SignedIn { server, me };
    s.read_account();
    s.send(Msg::ToggleTeamMenu);
    s.send(Msg::AskInviteTeam);
    s
}

/// The team menu, Ana only a member of Acme: "Invite people…" is off, with why.
pub fn team_menu_no_invite() -> Scene {
    let mut s = now();
    s.account = ana_signed_in();
    s.read_account();
    s.send(Msg::ToggleTeamMenu);
    s
}

/// The team menu, open: "Invite people…" is in it.
pub fn team_menu_invite() -> Scene {
    let mut s = now();
    s.account = ana_owner();
    s.read_account();
    s.send(Msg::ToggleTeamMenu);
    s
}
