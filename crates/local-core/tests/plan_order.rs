//! The order between plans through the local socket's routes: the list of plans sends what each
//! file says, and one route changes a line of it, in real files.

use api::project::{ProjectRef, Projects, ShortcutView};
use api::requests::One;
use api::socket::SocketRequest;
use api::{MachineId, ProjectId, RepositoryId, ShortcutId, TeamId, Time, Word};
use local_core::files::{PassOptions, folder_of, pass};
use local_core::local::ApiCall;
use local_core::local_routes::LocalRoutes;
use local_core::net::{NetConfig, Reply, Server, http_client};
use local_core::stored::StoreLocal;
use rules::actions::Surface;
use rules::plan_order as words;
use rules::project::ShortcutStatus;
use rules::project_file::{FileSync, HeldBack, MAX_FILE_BYTES, VersionSource};
use rules::project_presence::{FETCH_UP_TO_MIN, Presence};
use rules::session::{Agent, HookEvent};
use rules::{Code, Millis};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use store::Store;
use testkit::core::FakeCore;
use testkit::server::{FakeServer, TestPerson, new_id};

const T0: Millis = Millis(1_800_000_000_000);

const STOCK: &str = "plans/stock.md";
const PRICES: &str = "plans/prices.md";
const LAUNCH: &str = "plans/launch.md";
const READER: &str = "personal/plans/card-reader.md";

fn now() -> Millis {
    T0
}

struct Temp(PathBuf);

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A computer with the project shop, as the app sees it.
struct Place {
    _home: Temp,
    folders: platform::Folders,
    local: Arc<StoreLocal>,
    project: String,
}

fn home() -> (Temp, platform::Folders) {
    let root = std::env::temp_dir().join(format!("as-plan-order-{}", new_id()));
    std::fs::create_dir_all(&root).unwrap();
    let vars = platform::Vars {
        rondun_home: Some(root.clone()),
        user_id: Some("test".into()),
        ..platform::Vars::default()
    };
    let folders = platform::Folders::resolve(platform::Os::current(), &vars).unwrap();
    std::fs::create_dir_all(folders.data()).unwrap();
    (Temp(root), folders)
}

fn open_store(folders: &platform::Folders) -> Store {
    Store::open(&folders.data().join(store::FILE_NAME)).unwrap()
}

/// The core's answers on this data. A second one is another program with its own turn.
fn core_of(folders: &platform::Folders) -> Arc<StoreLocal> {
    let local = Arc::new(StoreLocal::new(open_store(folders), now));
    local.keep_files_in(folders.clone());
    local
}

fn ask(
    local: &Arc<StoreLocal>,
    surface: Surface,
    name: &str,
    params: &[&str],
    body: &Value,
) -> (u16, Value) {
    let routes = LocalRoutes {
        setup: Err("no settings files in this test".into()),
        facts: local.clone(),
        now,
    };
    let route = api::routes::route(name).unwrap();
    let path = api::routes::fill(route.path, params);
    let answer = routes
        .answer(&ApiCall {
            method: route.method,
            path: &path,
            body: Some(body).filter(|b| !b.is_null()),
            surface,
        })
        .unwrap_or_else(|| panic!("{name} is no route of this core"));
    (answer.status, answer.body)
}

fn start(id: &str) -> store::Event {
    store::Event {
        root_key: "path:/work/shop".into(),
        repository_name: "shop".into(),
        agent: Word(Agent::ClaudeCode),
        external_id: id.into(),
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
    }
}

impl Place {
    /// A project of this computer alone.
    fn new() -> Place {
        let (home, folders) = home();
        Place::of(home, folders, &start("c1"))
    }

    /// The project of the repository where a session starts.
    fn of(home: Temp, folders: platform::Folders, event: &store::Event) -> Place {
        let local = core_of(&folders);
        let session = local.with(|s, now| s.apply_event(event, now));
        let repository = session.unwrap().session.unwrap().repository_id;
        let project = local.try_with(|s, now| {
            local_core::files::project_of_repository(s, &folders, &repository, now).unwrap()
        });
        Place {
            _home: home,
            folders,
            local,
            project: project.unwrap().id,
        }
    }

    fn with<T>(&self, f: impl FnOnce(&mut Store) -> T) -> T {
        self.local.try_with(|s, _| f(s)).unwrap()
    }

    fn folder(&self) -> PathBuf {
        folder_of(
            &self.folders,
            &self.with(|s| s.project(&self.project).unwrap()),
        )
    }

    fn at(&self, path: &str) -> PathBuf {
        self.folder().join(path)
    }

    /// A file that is there and that the store knows.
    fn plan(&self, path: &str, text: &str) -> String {
        let body = json!({"path": path, "content": text});
        let (status, body) = self.ask("local_project_file_create", &[&self.project], &body);
        assert_eq!(status, 200, "{path}: {body}");
        body["id"].as_str().unwrap().to_owned()
    }

    /// A plan in the project docs of this computer: the ids of both.
    fn plan_of_another_project(&self, path: &str, text: &str) -> (String, String) {
        self.with(|s| {
            let mut event = start("d1");
            event.root_key = "path:/work/docs".into();
            event.repository_name = "docs".into();
            let repository = s.apply_event(&event, T0).unwrap().session.unwrap();
            let repository = repository.repository_id;
            let (folders, by) = (&self.folders, VersionSource::Folder);
            let docs = local_core::files::project_of_repository(s, folders, &repository, T0);
            let docs = docs.unwrap().id;
            let file =
                local_core::files::write_text(s, folders, &docs, path, text, None, by, None, T0);
            (docs, file.unwrap().id)
        })
    }

    /// Writes as an editor does: rondun hears nothing of it.
    fn edit(&self, path: &str, bytes: impl AsRef<[u8]>) {
        std::fs::write(self.at(path), bytes).unwrap();
    }

    fn text(&self, path: &str) -> String {
        std::fs::read_to_string(self.at(path)).unwrap()
    }

    fn id(&self, path: &str) -> String {
        let row = self.with(|s| s.file_at(&self.project, path).unwrap());
        row.unwrap_or_else(|| panic!("no file {path}")).id
    }

    fn ask(&self, name: &str, params: &[&str], body: &Value) -> (u16, Value) {
        ask(&self.local, Surface::App, name, params, body)
    }

    fn order(&self, path: &str, body: &Value) -> (u16, Value) {
        let (project, file) = (self.project.as_str(), self.id(path));
        self.ask("local_project_file_order", &[project, &file], body)
    }

    fn change(&self, path: &str, body: &Value) -> Value {
        let (status, answer) = self.order(path, body);
        assert_eq!(status, 200, "{path} {body}: {answer}");
        answer
    }

    /// The refusal of a change, which leaves the file as it is.
    fn refused(&self, path: &str, body: &Value) -> (u16, String, String) {
        let before = std::fs::read(self.at(path)).ok();
        let (status, answer) = self.order(path, body);
        assert_ne!(status, 200, "{path} {body}: {answer}");
        assert_eq!(std::fs::read(self.at(path)).ok(), before, "{path} {body}");
        let of = |key: &str| answer["error"][key].as_str().unwrap().to_owned();
        (status, of("code"), of("message"))
    }

    fn undo(&self, path: &str, answer: &Value) -> (u16, Value) {
        let (project, file) = (self.project.as_str(), self.id(path));
        self.ask(
            "local_project_file_restore",
            &[project, &file],
            &answer["undo"],
        )
    }

    /// What the list of plans says about the order of one.
    fn listed(&self, path: &str) -> Value {
        let (status, body) = self.ask("local_plans", &[], &Value::Null);
        assert_eq!(status, 200, "{body}");
        let plans = body["plans"].as_array().unwrap();
        let plan = plans.iter().find(|p| p["path"] == path);
        plan.unwrap_or_else(|| panic!("{path} in {body}"))["order"].clone()
    }
}

fn wait_for(plan: &str) -> Value {
    json!({"change": "wait_for", "plan": plan})
}

fn no_wait(plan: &str) -> Value {
    json!({"change": "no_wait", "plan": plan})
}

fn part_of(plan: &str) -> Value {
    json!({"change": "part_of", "plan": plan})
}

/// The refusal for a reason of the rules.
fn wrong(message: &str) -> (u16, String, String) {
    said(Code::WrongState, message)
}

fn said(code: Code, message: &str) -> (u16, String, String) {
    let word = rules::ClosedList::as_str(code).to_owned();
    (code.http_status(), word, message.to_owned())
}

#[test]
fn the_list_of_plans_sends_the_lines_as_they_stand() {
    let p = Place::new();
    p.plan(STOCK, "# Stock\n\n- [ ] Count\n");
    let head = "Waits for: plans\\stock.md, `the owner: buy (two)`\nDone: soon\n";
    p.plan(
        PRICES,
        &format!("# Prices\n\n{head}\nWords.\n\n## Later\n\nPart of: plans/no.md\n"),
    );
    let folder = p.folder();
    let folder = folder.file_name().unwrap().to_str().unwrap();
    assert_eq!(
        p.listed(PRICES),
        json!({
            "lines": ["Waits for: plans\\stock.md, `the owner: buy (two)`", "Done: soon"],
            "folder": folder,
            "saved_by_session": false,
        })
    );
    assert_eq!(p.listed(STOCK)["lines"], json!([]));

    // The one that a session saves by itself, from its text on the disk.
    let session = p.local.with(|s, now| s.apply_event(&start("c2"), now));
    let session = session.unwrap().session.unwrap().id;
    let saved = p.with(|s| {
        local_core::files::save_session_plan(
            s,
            &p.folders,
            &session,
            "# Basket\n\n- [ ] Keep it\n",
            T0,
        )
        .unwrap()
        .unwrap()
    });
    assert_eq!(p.listed(&saved.path)["saved_by_session"], true);
    p.edit(&saved.path, "# Basket\n\nWaits for: plans/stock.md\n");
    assert_eq!(
        p.listed(&saved.path)["lines"],
        json!(["Waits for: plans/stock.md"])
    );
}

/// Each change writes its line, says what it left, does nothing the second time, and Undo gives
/// the very bytes back.
#[test]
fn each_change_writes_one_line_and_undo_gives_the_first_bytes() {
    let p = Place::new();
    let stock = p.plan(STOCK, "# Stock\n\n- [ ] Count\n");
    let launch = p.plan(LAUNCH, "# Launch\n");
    p.plan(PRICES, "# Prices\n");
    p.plan(READER, "# Card reader\n");
    let owner = "the owner: buy the reader";
    #[rustfmt::skip]
    let cases = [
        (PRICES, "# Prices\n\n- [ ] One\n", wait_for(&stock),
            "# Prices\n\nWaits for: plans/stock.md\n\n- [ ] One\n"),
        (PRICES, "\u{feff}# Prices\r\n\r\nWaits for: nothing\r\n\r\n- [x] One\r\n- [ ] Two", wait_for(&stock),
            "\u{feff}# Prices\r\n\r\nWaits for: plans/stock.md\r\n\r\n- [x] One\r\n- [ ] Two"),
        (PRICES, "# Prices\n", json!({"change": "wait_for", "who": "@Luis", "what": " order two scanners "}),
            "# Prices\n\nWaits for: @Luis: order two scanners\n"),
        (READER, "# Card reader\n", json!({"change": "wait_for", "what": "buy the reader"}),
            "# Card reader\n\nWaits for: the owner: buy the reader\n"),
        (PRICES, "# Prices\n\nWaits for: plans/stock.md, @Luis: count\n", no_wait(&stock),
            "# Prices\n\nWaits for: @Luis: count\n"),
        (PRICES, "# Prices\n\nWaits for: plans/gone.md\n", json!({"change": "no_wait", "written": "plans/gone.md"}),
            "# Prices\n\nWaits for: nothing\n"),
        (READER, "# Card reader\n\nWaits for: the owner: buy the reader\n", json!({"change": "did_it", "written": owner}),
            "# Card reader\n\nWaits for: nothing (done: buy the reader)\n"),
        (PRICES, "# Prices\n", part_of(&launch),
            "# Prices\n\nPart of: plans/launch.md\n"),
        (PRICES, "# Prices\n\nPart of: plans/launch.md\n\nWords.\n", json!({"change": "not_part_of"}),
            "# Prices\n\n\nWords.\n"),
        (PRICES, "# Prices\n", json!({"change": "done", "day": "2026-12-24"}),
            "# Prices\n\nDone: 2026-12-24\n"),
        (PRICES, "# Prices\n\nDone: 2026-12-24\n\nWords.\n", json!({"change": "not_done"}),
            "# Prices\n\n\nWords.\n"),
    ];
    for (path, before, body, after) in cases {
        p.edit(path, before);
        let first = p.change(path, &body);
        assert_eq!(p.text(path), after, "{body}");
        assert_eq!(first["changed"], true, "{body}");
        assert_eq!(first["order"], p.listed(path), "{body}");
        let lines = rules::plan_lines::lines(after);
        assert_eq!(first["order"]["lines"], json!(lines), "{body}");

        let again = p.change(path, &body);
        assert_eq!(p.text(path), after, "{body}");
        assert_eq!(
            (&again["changed"], &again["undo"]),
            (&json!(false), &Value::Null),
            "{body}"
        );
        assert_eq!(again["order"], first["order"], "{body}");

        let (status, view) = p.undo(path, &first);
        assert_eq!(status, 200, "{body}: {view}");
        assert_eq!(p.text(path), before, "{body}");
    }
}

/// One plan written in several ways is one wait: by its path, its name, a link, with `\` and by
/// its full path, on any system.
#[test]
fn every_text_of_a_wait_goes_with_one_change() {
    let p = Place::new();
    let stock = p.plan(STOCK, "# Stock\n\n- [ ] Count\n");
    let folder = p.folder();
    let folder = folder.file_name().unwrap().to_str().unwrap();
    let full = format!(r"C:\Users\Ana\rondun\projects\{folder}\plans\stock.md");
    let head = format!(
        "# Prices\n\nWaits for: plans/stock.md, @Luis: count\nWaits for: stock.md\n\
         Waits for: plans\\stock.md\nWaits for: `{full}`\nWaits for: [Stock](plans/stock.md)\n"
    );
    p.plan(PRICES, &head);
    let ways = [
        no_wait(&stock),
        json!({"change": "no_wait", "written": "stock.md"}),
        json!({"change": "no_wait", "written": "plans\\stock.md"}),
        json!({"change": "no_wait", "written": format!("`{full}`")}),
    ];
    for body in ways {
        p.edit(PRICES, &head);
        let answer = p.change(PRICES, &body);
        assert_eq!(
            p.text(PRICES),
            "# Prices\n\nWaits for: @Luis: count\n",
            "{body}"
        );
        // It waits for it already, in whatever words.
        assert_eq!(p.undo(PRICES, &answer).0, 200);
        assert_eq!(p.change(PRICES, &wait_for(&stock))["changed"], false);
    }
}

#[test]
fn a_name_with_a_space_or_a_bracket_is_written_so_that_it_is_read_back() {
    let p = Place::new();
    p.plan(PRICES, "# Prices\n");
    for path in [
        "plans/the stock.md",
        "plans/stock (spring), new.md",
        "Our notes/plans/año.md",
    ] {
        let id = p.plan(path, "# Any\n\n- [ ] One\n");
        let answer = p.change(PRICES, &wait_for(&id));
        assert_eq!(p.text(PRICES), format!("# Prices\n\nWaits for: `{path}`\n"));
        assert_eq!(answer["changed"], true);
        assert_eq!(p.change(PRICES, &no_wait(&id))["changed"], true);
        p.edit(PRICES, "# Prices\n");
    }
}

#[test]
fn only_a_person_changes_the_order_here() {
    let p = Place::new();
    let stock = p.plan(STOCK, "# Stock\n\n- [ ] Count\n");
    p.plan(PRICES, "# Prices\n");
    let (project, file) = (p.project.as_str(), p.id(PRICES));
    let route = "local_project_file_order";
    let (status, body) = ask(
        &p.local,
        Surface::Agent,
        route,
        &[project, &file],
        &wait_for(&stock),
    );
    assert_eq!(status, 403, "{body}");
    assert_eq!(body["error"]["code"], "not_allowed");
    assert_eq!(body["error"]["message"], words::ONLY_A_PERSON);
    assert_eq!(p.text(PRICES), "# Prices\n");
}

#[test]
fn a_request_says_what_its_change_needs_and_no_more() {
    let p = Place::new();
    let stock = p.plan(STOCK, "# Stock\n\n- [ ] Count\n");
    p.plan(PRICES, "# Prices\n");
    let bodies = [
        json!({}),
        json!({"change": "wait"}),
        json!({"change": "wait_for"}),
        json!({"change": "wait_for", "who": "@Luis"}),
        json!({"change": "wait_for", "plan": stock, "what": "count"}),
        json!({"change": "no_wait"}),
        json!({"change": "no_wait", "plan": stock, "written": "stock.md"}),
        json!({"change": "did_it", "plan": stock}),
        json!({"change": "part_of"}),
        json!({"change": "not_part_of", "plan": stock}),
        json!({"change": "done"}),
        json!({"change": "not_done", "day": "2026-12-24"}),
        json!({"change": "not_done", "more": 1}),
    ];
    for body in bodies {
        let (status, code, _) = p.refused(PRICES, &body);
        assert_eq!((status, code.as_str()), (400, "bad_input"), "{body}");
    }
    let does = |what: &str| json!({"change": "wait_for", "who": "@Luis", "what": what});
    let long = "é".repeat(201);
    for what in ["", " \t ", "one\ntwo", "one\u{0}two", &long] {
        let got = p.refused(PRICES, &does(what));
        assert_eq!(got, said(Code::BadInput, words::ONE_LINE_ONLY), "{what:?}");
    }
    // Words that the line would say as something else.
    let read_wrong = [
        json!({"change": "wait_for", "who": "@Luis Mora", "what": "count"}),
        json!({"change": "wait_for", "who": "Luis", "what": "count"}),
        json!({"change": "done", "day": "tomorrow"}),
        json!({"change": "done", "day": "2026-02-30"}),
    ];
    for body in read_wrong {
        let got = p.refused(PRICES, &body);
        assert_eq!(got, said(Code::BadInput, words::NOT_READ_BACK), "{body}");
    }
    assert_eq!(p.change(PRICES, &does(&"é".repeat(200)))["changed"], true);
}

/// The rules say no for a plan that can't be waited for, with its name.
#[test]
fn a_plan_that_cant_be_chosen_is_refused_with_its_name() {
    let p = Place::new();
    let prices = p.plan(PRICES, "# Prices\n\n- [ ] One\n");
    let stock = p.plan(STOCK, "# Stock\n\nWaits for: prices.md\n\n- [ ] Count\n");
    let launch = p.plan(LAUNCH, "# Launch\n\nDone: 2026-12-24\n");
    let reader = p.plan(READER, "# Card reader\n");
    let notes = p.plan("notes.md", "# Notes\n");
    let (_, other) = p.plan_of_another_project(STOCK, "# Pages\n");
    let cases = [
        (wait_for(&stock), "Stock: already waits for this one."),
        (wait_for(&prices), "Prices: it is this plan."),
        (wait_for(&launch), "Launch: it is done already."),
        (wait_for(&reader), "Card reader: only you can see it."),
        (part_of(&reader), "Card reader: only you can see it."),
        (wait_for(&other), "Pages: it is in another project."),
        (wait_for(&notes), "Notes: it is not in a folder plans."),
        (
            json!({"change": "done", "day": "2026-12-24"}),
            "This plan has steps: they say when it is done.",
        ),
        (
            json!({"change": "wait_for", "what": "buy it"}),
            "A shared plan needs the name of the person who does it.",
        ),
        (
            json!({"change": "wait_for", "who": "@Ana", "what": "end personal/plans/card-reader.md"}),
            "A shared plan can’t name a private one.",
        ),
    ];
    for (body, message) in cases {
        assert_eq!(p.refused(PRICES, &body), wrong(message), "{body}");
    }
    let gone = said(Code::NotFound, words::PICKED_IS_GONE);
    assert_eq!(p.refused(PRICES, &wait_for(&new_id())), gone);
    std::fs::remove_file(p.at(LAUNCH)).unwrap();
    assert_eq!(p.refused(PRICES, &wait_for(&launch)), gone);
}

/// Who takes a line back may do so, also when that leaves a circle or a done plan.
#[test]
fn a_circle_can_always_be_opened_again() {
    let p = Place::new();
    let prices = p.plan(
        PRICES,
        "# Prices\n\nWaits for: plans/stock.md\n\n- [ ] One\n",
    );
    let stock = p.plan(
        STOCK,
        "# Stock\n\nWaits for: plans/prices.md\n\n- [ ] Count\n",
    );
    assert_eq!(p.change(PRICES, &wait_for(&stock))["changed"], false);
    assert_eq!(p.change(STOCK, &no_wait(&prices))["changed"], true);
    assert_eq!(
        p.text(STOCK),
        "# Stock\n\nWaits for: nothing\n\n- [ ] Count\n"
    );
}

#[test]
fn a_file_that_cant_take_the_line_says_why() {
    let p = Place::new();
    let stock = p.plan(STOCK, "# Stock\n\n- [ ] Count\n");
    let body = wait_for(&stock);
    let missing = said(Code::NotFound, words::MOVED_OR_RENAMED);

    p.plan("notes.md", "# Notes\n");
    assert_eq!(p.refused("notes.md", &body), wrong(words::NOT_A_PLAN));

    p.plan(PRICES, "# Prices\n");
    p.edit(PRICES, b"# Prices \xff\n");
    assert_eq!(p.refused(PRICES, &body), wrong(words::NOT_TEXT));
    p.edit(PRICES, vec![b'a'; MAX_FILE_BYTES + 1]);
    assert_eq!(p.refused(PRICES, &body).1, "bad_input");

    // An editor renamed it: gone here, before and after rondun knows.
    let (project, prices) = (p.project.as_str(), p.id(PRICES));
    std::fs::rename(p.at(PRICES), p.at("plans/new-prices.md")).unwrap();
    assert_eq!(p.refused(PRICES, &body), missing);
    let (status, _) = p.ask(
        "local_project_files_delete",
        &[project],
        &json!({"files": [{"file": prices, "seen": null}]}),
    );
    assert_eq!(status, 200);
    p.with(|s| s.file(&prices).unwrap());
    assert_eq!(p.refused(PRICES, &body), missing);
    let (status, answer) = p.ask("local_project_file_order", &[project, &new_id()], &body);
    assert_eq!(
        (status, &answer["error"]["message"]),
        (404, &json!(words::MOVED_OR_RENAMED))
    );

    // The whole folder is away: nobody renamed the plan.
    std::fs::rename(p.folder(), p.folder().with_extension("away")).unwrap();
    let (status, code, why) = p.refused(STOCK, &body);
    assert_eq!((status, code.as_str()), (409, "wrong_state"), "{why}");
    std::fs::rename(p.folder().with_extension("away"), p.folder()).unwrap();

    // One that a session saves by itself.
    let session = p.local.with(|s, now| s.apply_event(&start("c2"), now));
    let session = session.unwrap().session.unwrap().id;
    let saved = p.with(|s| {
        local_core::files::save_session_plan(s, &p.folders, &session, "# Basket\n", T0)
            .unwrap()
            .unwrap()
    });
    assert_eq!(
        p.refused(&saved.path, &body),
        wrong(words::SAVED_BY_SESSION)
    );
}

/// The sentence of the disk is the system's; the person reads what it means for the plan.
#[test]
fn a_disk_that_refuses_is_told_in_words() {
    let p = Place::new();
    let stock = p.plan(STOCK, "# Stock\n\n- [ ] Count\n");
    p.plan(PRICES, "# Prices\n");
    let lock = p.folders.locks().join(format!("files-{}.lock", p.project));
    std::fs::remove_file(&lock).unwrap();
    std::fs::create_dir(&lock).unwrap();
    let got = p.refused(PRICES, &wait_for(&stock));
    assert_eq!(got, said(Code::LocalStore, words::CANT_BE_WRITTEN));
}

/// The store can't record what was written, as on a disk with no room left: the plan is as it was,
/// and nobody is told otherwise.
#[test]
fn a_change_that_can_not_be_recorded_is_not_in_the_file() {
    let p = Place::new();
    let stock = p.plan(STOCK, "# Stock\n\n- [ ] Count\n");
    p.plan(PRICES, "# Prices\n");
    let data = rusqlite::Connection::open(p.folders.data().join(store::FILE_NAME)).unwrap();
    let refuse = "CREATE TRIGGER no_room BEFORE INSERT ON project_file_versions \
                  BEGIN SELECT RAISE(ABORT, 'database or disk is full'); END";
    data.execute_batch(refuse).unwrap();
    let not_written = said(Code::LocalStore, words::CANT_BE_WRITTEN);
    assert_eq!(p.refused(PRICES, &wait_for(&stock)), not_written);
    // Nor is what an editor typed there gone.
    p.edit(PRICES, "# Prices\n\nTyped.\n");
    assert_eq!(p.refused(PRICES, &wait_for(&stock)), not_written);
    let new = json!({"path": LAUNCH, "content": "# Launch\n"});
    let (status, body) = p.ask("local_project_file_create", &[&p.project], &new);
    assert_eq!(status, 500, "{body}");
    assert!(!p.at(LAUNCH).exists());

    data.execute_batch("DROP TRIGGER no_room").unwrap();
    let answer = p.change(PRICES, &wait_for(&stock));
    assert_eq!(p.undo(PRICES, &answer).0, 200);
    assert_eq!(p.text(PRICES), "# Prices\n\nTyped.\n");
}

/// Everybody who gets the file would read the name, whoever writes it and with what.
#[test]
fn a_person_saves_no_shared_plan_with_the_name_of_a_private_one() {
    let p = Place::new();
    p.plan(READER, "# Card reader\n");
    let text = |line: &str| format!("# Launch\n\n{line}\n");
    let from = p.folders.data().join("launch.md");
    for line in [
        "Waits for: personal/plans/card-reader.md",
        "Part of: personal/plans/card-reader.md",
        "Waits for: card-reader.md",
    ] {
        let body = json!({"path": LAUNCH, "content": text(line)});
        let (status, answer) = p.ask("local_project_file_create", &[&p.project], &body);
        let refused = (400, &json!("A shared plan can’t name a private one."));
        assert_eq!((status, &answer["error"]["message"]), refused, "{line}");

        std::fs::write(&from, text(line)).unwrap();
        let body = api::project_media::LocalFilePut {
            from: from.to_str().unwrap().to_owned(),
            path: LAUNCH.to_owned(),
            seen: None,
        };
        let by = VersionSource::Folder;
        let put = p.with(|s| local_core::files::put::put(s, &p.folders, &p.project, &body, by, T0));
        let refused = put.unwrap_err().refusal();
        assert_eq!(refused.message, "A shared plan can’t name a private one.");
        assert!(!p.at(LAUNCH).exists(), "{line}");
    }
    // The way it is said, and a private plan may name it.
    p.plan(LAUNCH, &text("Waits for: @Ana: a private plan"));
    let mine = text("Waits for: card-reader.md");
    p.plan("personal/plans/launch.md", &mine);
    // What is no plan has no order: there it is a word like any other.
    let line = text("Waits for: personal/plans/card-reader.md");
    for path in [
        "notes.md",
        "docs/launch.md",
        "plans/launch.txt",
        "plans/launch.csv",
    ] {
        p.plan(path, &line);
        assert_eq!(p.text(path), line, "{path}");
    }
}

/// A plan that comes from another project is new in this one, and so are the names in it.
#[test]
fn a_shared_plan_with_the_name_of_a_private_one_is_not_moved() {
    let p = Place::new();
    p.plan(READER, "# Card reader\n");
    let to = json!({"target_project": p.project});
    let move_here = |path: &str, text: &str| {
        let (docs, file) = p.plan_of_another_project(path, text);
        let got = p.ask("local_project_file_move", &[&docs, &file], &to);
        let docs = folder_of(&p.folders, &p.with(|s| s.project(&docs).unwrap()));
        (got, std::fs::read_to_string(docs.join(path)).ok())
    };
    for (path, line) in [
        (LAUNCH, "Waits for: personal/plans/card-reader.md"),
        (PRICES, "Part of: card-reader.md"),
    ] {
        let text = format!("# Launch\n\n{line}\n");
        let ((status, answer), stays) = move_here(path, &text);
        let refused = (400, &json!("A shared plan can’t name a private one."));
        assert_eq!((status, &answer["error"]["message"]), refused, "{line}");
        // It is where it was.
        assert_eq!(stays.as_ref(), Some(&text), "{line}");
        assert!(!p.at(path).exists(), "{line}");

        for path in [format!("personal/{path}"), path.replace("plans/", "notes/")] {
            let ((status, answer), stays) = move_here(&path, &text);
            assert_eq!((status, stays), (200, None), "{path}: {answer}");
            assert_eq!(p.text(&path), text, "{path}");
        }
    }
}

/// The person asked for the old text, and the history has it anyway. The app warns beside the plan.
#[test]
fn undo_gives_a_shared_plan_the_name_of_a_private_one_back() {
    let p = Place::new();
    p.plan(READER, "# Card reader\n");
    p.plan(LAUNCH, "# Launch\n");
    let named = "# Launch\n\nWaits for: personal/plans/card-reader.md\n";
    p.edit(LAUNCH, named);
    let written = "personal/plans/card-reader.md";
    let answer = p.change(LAUNCH, &json!({"change": "no_wait", "written": written}));
    assert_ne!(p.text(LAUNCH), named);
    let (status, body) = p.undo(LAUNCH, &answer);
    assert_eq!(status, 200, "{body}");
    assert_eq!(p.text(LAUNCH), named);
}

/// A name that Windows can't hold comes from an editor, and rondun reads the file. So it is
/// changed, and the change is taken back.
#[tokio::test]
async fn a_plan_with_an_odd_name_is_changed_and_undone_as_any_other() {
    // Windows makes no such file.
    if platform::Os::current() == platform::Os::Windows {
        return;
    }
    let p = Place::new();
    let stock = p.plan(STOCK, "# Stock\n\n- [ ] Count\n");
    let paths = [
        "plans/What next?.md",
        "plans/Shop: phase 2.md",
        "plans/say \"hi\".md",
        "plans/aux.md",
        "plans/ first.md",
    ];
    let text = "# Any\n\n- [ ] One\n";
    for path in paths {
        p.edit(path, text);
        settle(&p.at(path));
    }
    let mut store = open_store(&p.folders);
    let options = PassOptions::core(Duration::from_secs(30));
    pass(&mut store, &p.folders, &p.project, None, &options).await;
    for path in paths {
        let answer = p.change(path, &wait_for(&stock));
        assert_ne!(p.text(path), text, "{path}");
        let (status, body) = p.undo(path, &answer);
        assert_eq!(status, 200, "{path}: {body}");
        assert_eq!(p.text(path), text, "{path}");
    }
    // A new file still gets a name that every computer of the team can hold.
    let new = json!({"path": "plans/Why?.md", "content": text});
    let (status, _) = p.ask("local_project_file_create", &[&p.project], &new);
    assert_eq!(status, 400);
}

/// An editor saves at any moment while a line is written. What it saved is in the file at the end,
/// whoever was first.
#[test]
fn a_save_at_the_same_moment_is_never_lost() {
    // There two files change places in one step. On Linux not every disk that a test may run on can
    // do that, and Windows can't. Then a moment is left, too short for a test to meet it each time
    // and too long to say never.
    if platform::Os::current() != platform::Os::MacOs {
        return;
    }
    let p = Place::new();
    let stock = p.plan(STOCK, "# Stock\n\n- [ ] Count\n");
    p.plan(PRICES, "# Prices\n");
    for round in 0..100_u32 {
        p.edit(PRICES, "# Prices\n");
        let typed = format!("Typed {round}.");
        let (at, text) = (p.at(PRICES), format!("# Prices\n\n{typed}\n"));
        let beside = p.folders.data().join("editor.md");
        let editor = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_micros(u64::from(round) * 150));
            std::fs::write(&beside, text).unwrap();
            std::fs::rename(&beside, &at).unwrap();
        });
        let (status, _) = p.order(PRICES, &wait_for(&stock));
        editor.join().unwrap();
        assert!([200, 409].contains(&status), "{round}: {status}");
        assert!(
            p.text(PRICES).contains(&typed),
            "{round}: {}",
            p.text(PRICES)
        );
    }
}

#[test]
fn a_link_to_a_file_elsewhere_is_not_written() {
    // On Windows a link takes a right that a test may not have.
    if platform::Os::current() == platform::Os::Windows {
        return;
    }
    let p = Place::new();
    let stock = p.plan(STOCK, "# Stock\n\n- [ ] Count\n");
    p.plan(PRICES, "# Prices\n");
    let outside = p.folders.data().join("mine.md");
    std::fs::write(&outside, "# Mine\n").unwrap();
    std::fs::remove_file(p.at(PRICES)).unwrap();
    platform::make_link(&outside, &p.at(PRICES)).unwrap();
    let (status, code, _) = p.refused(PRICES, &wait_for(&stock));
    assert_eq!((status, code.as_str()), (400, "bad_input"));
    assert!(p.at(PRICES).symlink_metadata().unwrap().is_symlink());
    assert_eq!(std::fs::read_to_string(outside).unwrap(), "# Mine\n");
}

/// What the person typed in an editor, which rondun has not seen yet, stays: in the file, and in
/// what Undo gives back.
#[test]
fn an_edit_that_rondun_has_not_seen_stays_and_undo_never_takes_a_later_one() {
    let p = Place::new();
    let stock = p.plan(STOCK, "# Stock\n\n- [ ] Count\n");
    p.plan(PRICES, "# Prices\n");
    let typed = "# Prices\n\nTyped a second ago.\n";
    p.edit(PRICES, typed);
    let answer = p.change(PRICES, &wait_for(&stock));
    let changed = "# Prices\n\nWaits for: plans/stock.md\n\nTyped a second ago.\n";
    assert_eq!(p.text(PRICES), changed);

    let ticked = format!("{changed}\n- [x] One\n");
    p.edit(PRICES, &ticked);
    let (status, body) = p.undo(PRICES, &answer);
    assert_eq!(
        (status, &body["error"]["code"]),
        (409, &json!("stale")),
        "{body}"
    );
    assert_eq!(p.text(PRICES), ticked);

    p.edit(PRICES, changed);
    assert_eq!(p.undo(PRICES, &answer).0, 200);
    assert_eq!(p.text(PRICES), typed);
}

/// Agents read the copies in their checkout, so those say it at once, also after Undo.
#[test]
fn the_copy_in_a_checkout_follows() {
    let (home, folders) = home();
    let checkout = home.0.join("shop");
    std::fs::create_dir_all(&checkout).unwrap();
    let made = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&checkout)
        .status();
    assert!(made.unwrap().success());
    let mut event = start("c1");
    let top = checkout.to_str().unwrap();
    event.root_key = format!("path:{top}");
    event.folder = Some(top.to_owned());
    let p = Place::of(home, folders, &event);
    let stock = p.plan(STOCK, "# Stock\n\n- [ ] Count\n");
    p.plan(PRICES, "# Prices\n");
    let copy =
        || std::fs::read_to_string(checkout.join(".rondun/files/shop").join(PRICES)).unwrap();
    assert_eq!(copy(), "# Prices\n");
    let answer = p.change(PRICES, &wait_for(&stock));
    assert_eq!(copy(), "# Prices\n\nWaits for: plans/stock.md\n");
    assert_eq!(p.undo(PRICES, &answer).0, 200);
    assert_eq!(copy(), "# Prices\n");
}

/// Two programs ask at once, and both look at the plans before either has written, if they may.
/// Together they would close a circle: one is refused.
#[test]
fn two_changes_at_once_never_close_a_circle() {
    let p = Place::new();
    let stock = p.plan(STOCK, "# Stock\n\n- [ ] Count\n");
    let prices = p.plan(PRICES, "# Prices\n\n- [ ] One\n");
    let lock = p.folders.locks().join(format!("files-{}.lock", p.project));
    let held = platform::FileLock::acquire(&lock, Duration::from_secs(5)).unwrap();
    let ask_for = |file: &str, body: Value| {
        let (local, project, file) = (core_of(&p.folders), p.project.clone(), file.to_owned());
        let route = "local_project_file_order";
        std::thread::spawn(move || ask(&local, Surface::App, route, &[&project, &file], &body))
    };
    let both = [
        ask_for(&prices, wait_for(&stock)),
        ask_for(&stock, wait_for(&prices)),
    ];
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        both.iter().all(|one| !one.is_finished()),
        "both wait for the lock"
    );
    drop(held);
    let answers = both.map(|one| one.join().unwrap());
    let mut status = answers.clone().map(|(status, _)| status);
    status.sort_unstable();
    assert_eq!(status, [200, 409], "{answers:?}");
    let refused = answers.iter().find(|(status, _)| *status == 409).unwrap();
    let why = refused.1["error"]["message"].as_str().unwrap();
    assert!(why.ends_with(": already waits for this one."), "{why}");
    let waits = [STOCK, PRICES].map(|path| p.text(path).contains("Waits for:"));
    assert_ne!(waits[0], waits[1]);
}

/// An editor saves the plan after the core read it and before it writes. The core reads the
/// other plans in between: here they are pipes, so each read waits for the test. Not on Windows,
/// whose folders hold no pipes.
mod an_editor {
    use super::*;
    use std::fs::File;
    use std::io::Write;
    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::mpsc;
    use std::thread::JoinHandle;

    const FIRST: &str = "plans/a.md";
    const SECOND: &str = "plans/b.md";

    struct Race {
        p: Place,
        answer: JoinHandle<(u16, Value)>,
        /// The pipes that the core has opened, out of its way.
        opened: Vec<PathBuf>,
    }

    fn make_pipe(at: &Path) {
        let made = Command::new("mkfifo").arg(at).status().unwrap();
        assert!(made.success());
    }

    /// A change of the plan for prices, whose core reads two pipes after it.
    fn race() -> Race {
        let p = Place::new();
        let stock = p.plan(STOCK, "# Stock\n\n- [ ] Count\n");
        for path in [FIRST, SECOND, PRICES] {
            p.plan(path, "# Any\n");
        }
        for path in [FIRST, SECOND] {
            std::fs::remove_file(p.at(path)).unwrap();
            make_pipe(&p.at(path));
        }
        let (local, project, file) = (core_of(&p.folders), p.project.clone(), p.id(PRICES));
        let route = "local_project_file_order";
        let answer = std::thread::spawn(move || {
            ask(
                &local,
                Surface::App,
                route,
                &[&project, &file],
                &wait_for(&stock),
            )
        });
        let opened = Vec::new();
        Race { p, answer, opened }
    }

    impl Race {
        /// The core reads the plans once. `save`: what the editor saves meanwhile.
        fn read_once(&mut self, save: Option<&str>) {
            // Somebody reads there, so the plan itself was read.
            let first = self.pipe(FIRST);
            if let Some(text) = save {
                self.p.edit(PRICES, text);
            }
            feed(first);
            feed(self.pipe(SECOND));
        }

        /// The end to write of a pipe, once the core reads it. Its place has a new one then, for
        /// the next time.
        fn pipe(&mut self, path: &str) -> File {
            let at = self.p.at(path);
            let (tell, open) = mpsc::channel();
            let there = at.clone();
            // Comes back when somebody reads.
            std::thread::spawn(move || tell.send(File::options().write(true).open(there)));
            let pipe = loop {
                match open.recv_timeout(Duration::from_millis(1)) {
                    Ok(pipe) => break pipe.unwrap(),
                    Err(_) => assert!(!self.answer.is_finished(), "it never read {path}"),
                }
                self.wake();
            };
            let away = self.p.folders.data().join(format!("{}.pipe", new_id()));
            std::fs::rename(&at, &away).unwrap();
            self.opened.push(away);
            make_pipe(&at);
            pipe
        }

        /// macOS does not always wake a reader when the end to write is closed: it is closed again.
        /// With both ends no open waits.
        fn wake(&self) {
            for pipe in &self.opened {
                drop(File::options().read(true).write(true).open(pipe));
            }
        }

        fn answer(self) -> (u16, Value, Place) {
            while !self.answer.is_finished() {
                self.wake();
                std::thread::sleep(Duration::from_millis(1));
            }
            let (status, body) = self.answer.join().unwrap();
            (status, body, self.p)
        }
    }

    /// Gives the core the text of a plan, to its end.
    fn feed(mut pipe: File) {
        pipe.write_all(b"# Any\n").unwrap();
    }

    #[test]
    fn saves_once_in_between_and_the_change_is_made_in_its_text() {
        if platform::Os::current() == platform::Os::Windows {
            return;
        }
        let mut race = race();
        race.read_once(Some("# Prices\n\nTyped meanwhile.\n"));
        race.read_once(None);
        let (status, body, p) = race.answer();
        assert_eq!(status, 200, "{body}");
        assert_eq!(
            p.text(PRICES),
            "# Prices\n\nWaits for: plans/stock.md\n\nTyped meanwhile.\n"
        );
    }

    #[test]
    fn saves_again_and_again_and_nothing_is_written() {
        if platform::Os::current() == platform::Os::Windows {
            return;
        }
        let mut race = race();
        race.read_once(Some("# Prices\n\nOne.\n"));
        race.read_once(Some("# Prices\n\nTwo.\n"));
        let (status, body, p) = race.answer();
        assert_eq!(status, 409, "{body}");
        assert_eq!(body["error"]["code"], "stale");
        assert_eq!(p.text(PRICES), "# Prices\n\nTwo.\n");
    }
}

/// The projects of a cloud key: a sandbox keeps the full path of each folder, and what a shortcut
/// leads to is read only.
#[tokio::test]
async fn a_shortcuts_plans_are_read_only_and_a_full_folder_path_is_one_name() {
    let (home, folders) = home();
    let mut store = open_store(&folders);
    let session = store
        .apply_event(&start("c1"), T0)
        .unwrap()
        .session
        .unwrap();
    let project = |name: &str| ProjectRef {
        id: ProjectId::new(new_id()),
        name: name.to_owned(),
    };
    let (own, brand) = (project("shop"), project("brand"));
    let root = home.0.join("my checkout/.rondun/files");
    store
        .keep_cloud_projects(
            &store::CloudProjects {
                repository: &session.repository_id,
                team: "t1",
                project: &own,
                shortcuts: &[ShortcutView {
                    id: ShortcutId::new(new_id()),
                    repository: RepositoryId::new(&session.repository_id),
                    source: brand.clone(),
                    prefix: String::new(),
                    status: ShortcutStatus::Active.into(),
                    created_by: None,
                    created_at: Time::from(T0),
                    actions: vec![],
                }],
                folder: &|name| root.join(name).to_str().unwrap().to_owned(),
            },
            T0,
        )
        .unwrap();
    let place = |project: &ProjectRef| Place {
        _home: Temp(home.0.clone()),
        folders: folders.clone(),
        local: core_of(&folders),
        project: project.id.as_str().to_owned(),
    };
    let (shop, brand) = (place(&own), place(&brand));
    let stock = shop.plan(STOCK, "# Stock\n\n- [ ] Count\n");
    shop.plan(PRICES, "# Prices\n");
    assert_eq!(shop.listed(PRICES)["folder"], "shop");
    shop.change(PRICES, &wait_for(&stock));
    shop.edit(
        PRICES,
        format!("# Prices\n\nWaits for: `{}`\n", shop.at(STOCK).display()),
    );
    assert_eq!(shop.change(PRICES, &wait_for(&stock))["changed"], false);

    // The team's plan, which a pass finds in the folder.
    let mut one_pass = async || {
        let options = PassOptions::core(Duration::from_secs(30));
        pass(&mut store, &folders, &brand.project, None, &options).await
    };
    one_pass().await;
    std::fs::create_dir_all(brand.at("plans")).unwrap();
    brand.edit(STOCK, "# Colours\n");
    settle(&brand.at(STOCK));
    one_pass().await;
    let row = brand.with(|s| s.file_at(&brand.project, STOCK).unwrap().unwrap());
    assert_eq!((row.on_disk, row.held), (true, Some(HeldBack::ReadOnly)));
    let (status, code, _) = brand.refused(STOCK, &json!({"change": "done", "day": "2026-12-24"}));
    assert_eq!((status, code.as_str()), (403, "not_allowed"));
}

/// Dates a file 10 seconds back: a scan leaves one that has just changed.
fn settle(at: &Path) {
    let file = std::fs::File::options().write(true).open(at).unwrap();
    let past = SystemTime::now() - Duration::from_secs(10);
    file.set_modified(past).unwrap();
}

/// The computer of a person of a team, and the connection for its passes.
async fn in_a_team(
    fake: &FakeServer,
    person: &TestPerson,
    team: &TeamId,
    project: &ProjectId,
) -> (Place, Store, Server) {
    let (home, folders) = home();
    let mut store = open_store(&folders);
    let token = fake.add_machine(person, &MachineId::new(new_id()), "anas-mac");
    let http = http_client(&NetConfig::default()).unwrap();
    let server = Server::new(http, &fake.url, Some(token));
    let listed = server
        .route::<(), One<Projects>>("projects", &[team.as_str()], None, None)
        .await;
    let Reply::Done { answer, .. } = listed else {
        panic!("the team's projects are listed");
    };
    let mut projects = answer.view.projects.into_iter();
    let view = projects.find(|p| p.id == *project).unwrap();
    let project = store.seen_project(&view, &|_: &str| false).unwrap().id;
    let place = Place {
        _home: home,
        local: core_of(&folders),
        folders,
        project,
    };
    (place, store, server)
}

#[tokio::test]
async fn a_file_in_conflict_or_not_on_this_computer_is_not_written() {
    let fake = FakeServer::start().await;
    fake.use_bucket(true);
    let ana = fake.add_person("ana");
    let team = fake.add_team(&ana);
    let project = fake.add_project(&team, "shop");
    let (p, mut store, server) = in_a_team(&fake, &ana, &team, &project).await;
    let settings = store.files_settings().unwrap();
    store
        .change_files_settings(settings.version, FETCH_UP_TO_MIN)
        .unwrap();
    let mut one_pass = async || {
        let options = PassOptions::core(Duration::from_secs(30));
        pass(&mut store, &p.folders, &p.project, Some(&server), &options).await
    };
    let done = json!({"change": "done", "day": "2026-12-24"});

    // The team has it, and it is too big to come by itself.
    let big = vec![b'a'; MAX_FILE_BYTES + 1];
    fake.save_big_file(&ana, &project, LAUNCH, &big, 0);
    one_pass().await;
    let row = p.with(|s| s.file_at(&p.project, LAUNCH).unwrap().unwrap());
    assert_eq!(
        (row.on_disk, row.presence),
        (false, Some(Presence::NotHere))
    );
    assert_eq!(p.refused(LAUNCH, &done), wrong(words::NOT_ON_THIS_COMPUTER));

    // Two versions, and the team's has not arrived.
    fake.save_project_file(&ana, &project, PRICES, b"# Prices of the team\n", 0);
    std::fs::create_dir_all(p.at("plans")).unwrap();
    p.edit(PRICES, "# Prices\n");
    settle(&p.at(PRICES));
    fake.lose_answer_once("project_file");
    one_pass().await;
    let row = p.with(|s| s.file_at(&p.project, PRICES).unwrap().unwrap());
    assert_eq!(row.sync, FileSync::Conflict);
    let (status, code, _) = p.refused(PRICES, &done);
    assert_eq!((status, code.as_str()), (409, "wrong_state"));

    // Both are in place: the file takes the line, the copy beside it is no plan of its own.
    one_pass().await;
    let copy = p.with(|s| s.files(&p.project).unwrap());
    let copy = copy.into_iter().find(|f| f.conflict_of.is_some()).unwrap();
    assert_eq!(p.refused(&copy.path, &done), wrong(words::NOT_A_PLAN));
    p.edit(PRICES, "# Prices of the team\n\n- [ ] One\n");
    let gone = said(Code::NotFound, words::PICKED_IS_GONE);
    assert_eq!(p.refused(PRICES, &wait_for(&copy.id)), gone);
    p.plan(STOCK, "# Stock\n\n- [ ] Count\n");
    assert_eq!(p.change(PRICES, &wait_for(&p.id(STOCK)))["changed"], true);
}

/// The fake core that the app's tests ask, beside the real one, with the same plans.
struct Both {
    p: Place,
    fake: Arc<FakeCore>,
}

impl Both {
    fn new(plans: &[(&str, &str)]) -> Both {
        let both = Both {
            p: Place::new(),
            fake: FakeCore::demo(T0.into()),
        };
        for (path, text) in plans {
            both.p.plan(path, text);
            both.put(path, text);
        }
        both
    }

    /// Gives the fake core a file that the real one has.
    fn put(&self, path: &str, text: &str) {
        let project = (self.p.project.as_str(), "shop");
        let file = self.p.id(path);
        self.fake.put_plan(project, &file, path, text, T0.into());
    }

    /// An editor saves the file, in both, and rondun has seen it.
    fn edit(&self, path: &str, text: &str) {
        let (folders, project) = (&self.p.folders, self.p.project.as_str());
        let seen = local_core::files::blobs::sha256_hex(self.p.text(path).as_bytes());
        let (seen, by) = (Some(seen.as_str()), VersionSource::Folder);
        self.p.with(|s| {
            let written =
                local_core::files::write_text(s, folders, project, path, text, seen, by, None, T0);
            written.unwrap()
        });
        self.put(path, text);
    }

    fn fake_answer(&self, name: &str, params: &[&str], body: &Value) -> (u16, Value) {
        let route = api::routes::route(name).unwrap();
        self.fake.answer(&SocketRequest {
            id: 1,
            method: route.method,
            path: api::routes::fill(route.path, params),
            body: Some(body.clone()).filter(|b| !b.is_null()),
        })
    }

    /// Asks both the same: they answer the same, and the files are the same after it.
    fn ask(&self, name: &str, params: &[&str], body: &Value) -> (u16, Value) {
        let (fake, mut answer) = self.fake_answer(name, params, body);
        let (real, mut body_of_real) = self.p.ask(name, params, body);
        // The fake core has no projects to show beside a refusal.
        for one in [&mut answer, &mut body_of_real] {
            one.as_object_mut().unwrap().remove("current");
        }
        assert_eq!((fake, &answer), (real, &body_of_real), "{name} {body}");
        (real, answer)
    }

    /// One change, and what the list of plans says after it.
    fn order(&self, path: &str, body: &Value) -> (u16, Value) {
        let file = self.p.id(path);
        let answer = self.ask("local_project_file_order", &[&self.p.project, &file], body);
        assert_eq!(self.fake.plan_text(&file), self.p.text(path), "{body}");
        self.list();
        answer
    }

    /// The list of plans. The fake core knows no sessions of a plan.
    fn list(&self) {
        let lists = [
            self.fake_answer("local_plans", &[], &Value::Null),
            self.p.ask("local_plans", &[], &Value::Null),
        ];
        let [fake, real] = lists.map(|(status, mut list)| {
            for plan in list["plans"].as_array_mut().unwrap() {
                let plan = plan.as_object_mut().unwrap();
                plan.retain(|key, _| !["session", "agents", "turns"].contains(&key.as_str()));
            }
            (status, list)
        });
        assert_eq!(fake, real);
    }

    /// Undo of a change. The answer is a view of the file, which the fake core has only in part.
    fn undo(&self, path: &str, answer: &Value) -> u16 {
        let file = self.p.id(path);
        let route = "local_project_file_restore";
        let status = self
            .ask(route, &[&self.p.project, &file], &answer["undo"])
            .0;
        assert_eq!(self.fake.plan_text(&file), self.p.text(path));
        self.list();
        status
    }
}

/// Every kind of request, in both cores: what is written, what changes nothing and what is
/// refused, word for word.
#[test]
fn the_fake_core_of_the_apps_tests_answers_as_this_one() {
    let both = Both::new(&[
        (STOCK, "# Stock\n\n- [ ] Count\n"),
        (PRICES, "# Prices\n"),
        (LAUNCH, "# Launch\n"),
        (READER, "# Card reader\n"),
        ("plans/old.md", "# Old\n\nDone: 2026-12-24\n"),
        (
            "plans/the reader (new).md",
            "# The new reader\n\n- [x] Buy it\n- [ ] Try it\n",
        ),
    ]);
    let id = |path: &str| both.p.id(path);
    let (stock, prices, launch) = (id(STOCK), id(PRICES), id(LAUNCH));
    let (reader, old, new) = (
        id(READER),
        id("plans/old.md"),
        id("plans/the reader (new).md"),
    );
    let person = |who: &str, what: &str| json!({"change": "wait_for", "who": who, "what": what});
    let mine = |what: &str| json!({"change": "wait_for", "what": what});
    let written = |change: &str, text: &str| json!({"change": change, "written": text});
    let done = |day: &str| json!({"change": "done", "day": day});
    let one = |change: &str| json!({ "change": change });
    let (gone, long) = (new_id(), "é".repeat(201));

    let waits = "# Prices\n\nWaits for: plans/stock.md, stock.md, @Luis: count\nWaits for: \
                 plans/gone.md\nWaits for: the table\nPart of: plans/launch.md\n\n- [ ] One\n";
    #[rustfmt::skip]
    let cases: &[(&str, &str, Vec<Value>)] = &[
        // What can be written, and the same once more.
        (PRICES, "# Prices\n\nWords.\n", vec![
            wait_for(&stock), wait_for(&new), wait_for(&launch), part_of(&launch), part_of(&stock),
            person("@Luis", " order two scanners "), done("2026-12-24"), one("not_done"),
            one("not_part_of"), no_wait(&launch), no_wait(&stock),
        ]),
        (PRICES, "\u{feff}# Prices\r\n\r\nWaits for: nothing\r\n\r\n- [ ] One", vec![
            wait_for(&stock), no_wait(&stock),
        ]),
        (READER, "# Card reader\n", vec![
            mine("buy the reader"), wait_for(&stock), written("did_it", "the owner: buy the reader"),
            no_wait(&stock), part_of(&launch), wait_for(&prices),
        ]),
        // One of several waits, by its plan and by a text.
        (PRICES, waits, vec![no_wait(&stock)]),
        (PRICES, waits, vec![written("no_wait", "stock.md")]),
        (PRICES, waits, vec![written("no_wait", "plans/gone.md"), written("no_wait", "the table")]),
        (PRICES, waits, vec![written("did_it", "@Luis: count")]),
        (PRICES, waits, vec![part_of(&new)]),
        // A plan, a text and a day that are not there.
        (PRICES, "# Prices\n", vec![
            no_wait(&stock), no_wait(&prices), written("no_wait", "stock.md"),
            written("did_it", "@Luis: count"), one("not_part_of"), one("not_done"),
        ]),
        // What the rules refuse.
        (PRICES, "# Prices\n\n- [ ] One\n", vec![
            wait_for(&prices), part_of(&prices), wait_for(&old), part_of(&old), wait_for(&reader),
            part_of(&reader), no_wait(&reader), done("2026-12-24"), mine("buy it"),
            person("@Ana", "end personal/plans/card-reader.md"), wait_for(&gone), no_wait(&gone),
            part_of(&gone),
        ]),
        (LAUNCH, "# Launch\n\nWaits for: plans/prices.md\n", vec![wait_for(&prices)]),
        (PRICES, "# Prices\n", vec![wait_for(&launch), part_of(&launch)]),
        (LAUNCH, "# Launch\n\nWaits for: plans/launch.md\n", vec![no_wait(&launch), wait_for(&stock)]),
        // What a line can't say.
        (PRICES, "# Prices\n", vec![
            person("@Luis", ""), person("@Luis", " \t "), person("@Luis", "one\ntwo"),
            person("@Luis", &long), person("@Luis Mora", "count"), person("Luis", "count"),
            person(" @Luis ", "count"), done("tomorrow"), done("2026-02-30"), done(" 2026-12-24"),
            done(""),
        ]),
        // A body that doesn't fit its change.
        (PRICES, "# Prices\n", vec![
            json!({}), one("wait"), one("wait_for"), one("no_wait"), one("did_it"), one("part_of"),
            one("done"), json!([]), json!({"change": "wait_for", "who": "@Luis"}),
            json!({"change": "wait_for", "plan": stock, "who": "@Luis"}),
            json!({"change": "wait_for", "plan": stock, "what": "count"}),
            json!({"change": "wait_for", "plan": gone, "what": ""}),
            json!({"change": "wait_for", "plan": stock, "day": "2026-12-24"}),
            json!({"change": "no_wait", "plan": stock, "written": "stock.md"}),
            json!({"change": "no_wait", "plan": stock, "who": "@Luis"}),
            json!({"change": "did_it", "plan": stock}),
            json!({"change": "part_of", "plan": stock, "who": "@Luis"}),
            json!({"change": "not_part_of", "plan": stock}),
            json!({"change": "not_part_of", "who": "@Luis"}),
            json!({"change": "done", "day": "2026-12-24", "what": "count"}),
            json!({"change": "not_done", "day": "2026-12-24"}),
            json!({"change": "not_done", "more": 1}),
        ]),
    ];
    for (path, text, bodies) in cases {
        both.edit(path, text);
        for body in bodies {
            let (status, answer) = both.order(path, body);
            // Both write the same bytes back, and only once.
            if status == 200 && answer["changed"] == true {
                assert_eq!(both.undo(path, &answer), 200);
                assert_eq!(both.undo(path, &answer), 409);
                both.order(path, body);
                assert_eq!(both.order(path, body).1["changed"], false, "{body}");
            }
        }
    }
    // A file that is no plan, one that a session saves by itself, one of another project, and
    // what is nowhere.
    both.p.plan("notes.md", "# Notes\n");
    both.put("notes.md", "# Notes\n");
    let session = both.p.local.with(|s, now| s.apply_event(&start("c2"), now));
    let session = session.unwrap().session.unwrap().id;
    let basket = "# Basket\n\n- [ ] Keep it\n";
    let saved = both.p.with(|s| {
        local_core::files::save_session_plan(s, &both.p.folders, &session, basket, T0)
            .unwrap()
            .unwrap()
    });
    both.put(&saved.path, basket);
    both.fake.session_saves_plan(&saved.file);
    let (docs, pages) = both.p.plan_of_another_project(STOCK, "# Pages\n");
    let project = (docs.as_str(), "docs");
    both.fake
        .put_plan(project, &pages, STOCK, "# Pages\n", T0.into());
    both.edit(PRICES, "# Prices\n");
    for (path, body) in [
        ("notes.md", wait_for(&stock)),
        ("notes.md", one("done")),
        (saved.path.as_str(), wait_for(&stock)),
        (PRICES, wait_for(&id("notes.md"))),
        (PRICES, wait_for(&pages)),
        (PRICES, part_of(&pages)),
        (PRICES, no_wait(&pages)),
        (PRICES, wait_for(&saved.file)),
    ] {
        both.order(path, &body);
    }
    let route = "local_project_file_order";
    let shop = both.p.project.as_str();
    for (project, file) in [(shop, &gone), (&docs, &prices), (&gone, &prices)] {
        for body in [wait_for(&stock), one("done")] {
            both.ask(route, &[project, file], &body);
        }
    }

    // Somebody takes away a plan that was just changed, and one that is chosen.
    let (_, changed) = both.order(PRICES, &wait_for(&stock));
    std::fs::remove_file(both.p.at(PRICES)).unwrap();
    both.fake.remove_plan(&prices);
    let restore = "local_project_file_restore";
    let (status, _) = both.ask(restore, &[shop, &prices], &changed["undo"]);
    assert_eq!(status, 409);
    for (file, body) in [(&prices, wait_for(&stock)), (&launch, wait_for(&prices))] {
        both.ask(route, &[shop, file], &body);
    }

    // Undo of what is not there, and of a file that changed.
    for (project, file) in [
        (shop, &prices),
        (shop, &gone),
        (&docs, &prices),
        (&gone, &prices),
    ] {
        for body in [
            json!({"n": 99, "seen": null}),
            json!({"n": 0, "seen": null}),
            json!({"n": 1, "seen": null}),
            json!({"n": 1, "seen": "0".repeat(64)}),
            json!({"seen": null}),
            json!({"n": 1}),
        ] {
            both.ask(route, &[project, file], &body);
        }
    }
}
