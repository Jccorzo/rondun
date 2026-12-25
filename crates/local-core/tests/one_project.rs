//! One repository is in one project on this machine, whatever comes first: a hook, the team's list,
//! a person's change on the web, or a new address of the repository. Each test runs whole rounds of
//! the core against the test team server, with git repositories and folders on disk.

use api::{MachineId, ProjectId, RepositoryId, TeamId};
use local_core::backoff::Backoff;
use local_core::daemon::system_now;
use local_core::files::blobs::sha256_hex;
use local_core::files::{mirror, tools, views};
use local_core::local::ApiCall;
use local_core::local_routes::LocalRoutes;
use local_core::net::{NetConfig, Server, http_client};
use local_core::run::{Core, FilesCtx};
use local_core::stored::StoreLocal;
use rules::Millis;
use rules::repository::Home;
use rules::session::{Agent, HookEvent};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};
use store::{Event, SessionRow, Store};
use testkit::server::{FakeServer, TestPerson, new_id};

const APP: &str = "https://github.com/acme/app.git";
const APP_KEY: &str = "github.com/acme/app";

/// One machine of a person, with its folders on disk, its store and its core.
struct Laptop {
    root: PathBuf,
    folders: platform::Folders,
    store: Store,
    core: Arc<Core<StoreLocal>>,
    signed_in: Arc<AtomicBool>,
    seq: i64,
}

impl Drop for Laptop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", dir.join("no-config"))
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}");
}

/// Dates a file a little back: a scan leaves one that changed a moment ago for the next pass.
fn settle(at: &Path) {
    let f = std::fs::File::options().write(true).open(at).unwrap();
    f.set_modified(SystemTime::now() - Duration::from_secs(10))
        .unwrap();
}

fn save(at: &Path, text: &str) {
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::write(at, text).unwrap();
    settle(at);
}

/// Every file below `dir` that isn't rondun's own, by its path, with its text.
fn files_in(dir: &Path) -> BTreeMap<String, String> {
    fn walk(top: &Path, dir: &Path, out: &mut BTreeMap<String, String>) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if e.file_type().unwrap().is_dir() {
                if name != ".mirror-state" {
                    walk(top, &e.path(), out);
                }
            } else if name != ".rondun-project" {
                let path = e.path().strip_prefix(top).unwrap().to_owned();
                let text = std::fs::read_to_string(e.path()).unwrap_or_default();
                out.insert(path.to_string_lossy().replace('\\', "/"), text);
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}

fn folders_in(dir: &Path) -> Vec<String> {
    let mut all: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name != ".mirror-state")
        .collect();
    all.sort();
    all
}

impl Laptop {
    fn new(fake: &FakeServer, person: &TestPerson) -> Laptop {
        let root = std::env::temp_dir().join(format!("rondun-one-project-{}", new_id()));
        std::fs::create_dir_all(root.join("work")).unwrap();
        // As a hook sees it: the real path.
        let root = platform::canonical_path(&root).unwrap();
        let vars = platform::Vars {
            home: Some(root.join("home")),
            rondun_home: Some(root.join("rondun")),
            user_id: Some("test".into()),
            ..platform::Vars::default()
        };
        let folders = platform::Folders::resolve(platform::Os::current(), &vars).unwrap();
        folders.create().unwrap();
        std::fs::create_dir_all(folders.data()).unwrap();
        let path = folders.data().join(store::FILE_NAME);
        let mut store = Store::open(&path).unwrap();
        let machine = store.machine_id(system_now()).unwrap();
        let token = fake.add_machine(person, &MachineId::new(machine), "laptop");
        let server = Server::new(
            http_client(&NetConfig::default()).unwrap(),
            &fake.url,
            Some(token),
        );
        let signed_in = Arc::new(AtomicBool::new(true));
        let is_in = signed_in.clone();
        let core = Core::new(
            Arc::new(StoreLocal::new(Store::open(&path).unwrap(), system_now)),
            Box::new(move || Ok(is_in.load(Ordering::SeqCst).then(|| server.clone()))),
            system_now,
        );
        let files = FilesCtx::new(Store::open(&path).unwrap(), folders.clone());
        assert!(core.files.set(files).is_ok());
        Laptop {
            root,
            folders,
            store,
            core,
            signed_in,
            seq: 0,
        }
    }

    fn work(&self, name: &str) -> PathBuf {
        self.root.join("work").join(name)
    }

    /// A git repository in `work/<name>`, with this remote.
    fn repository(&self, name: &str, remote: Option<&str>) -> PathBuf {
        let at = self.work(name);
        std::fs::create_dir_all(&at).unwrap();
        git(&at, &["init", "-q", "-b", "main"]);
        if let Some(remote) = remote {
            git(&at, &["remote", "add", "origin", remote]);
        }
        at
    }

    /// What a tool's event does in `checkout`: the store hears it, and the project's files are put
    /// beside the checkout. Returns the repository, and the folder that an agent is told, if one
    /// is.
    fn hook(&mut self, checkout: &Path) -> (String, Option<PathBuf>) {
        self.hook_at(checkout, system_now())
    }

    fn hook_at(&mut self, checkout: &Path, at: Millis) -> (String, Option<PathBuf>) {
        let found = local_core::repo_scan::find_git(checkout).unwrap();
        self.seq += 1;
        let event = Event {
            root_key: found.root_key.clone(),
            repository_name: found.name,
            agent: api::Word(Agent::ClaudeCode),
            external_id: checkout.to_string_lossy().into_owned(),
            parent_id: None,
            event: api::Word(HookEvent::Prompt),
            reason: None,
            attended: None,
            at: at.0,
            seq: self.seq,
            paths: vec![],
            tool_digests: Vec::new(),
            title: None,
            repeat_key: None,
            ran_shell: false,
            carries_context: true,
            takes_waiting: true,
            transcript_path: None,
            prompt: None,
            folder: Some(checkout.to_string_lossy().into_owned()),
            limit_resets_at: None,
            tool: None,
        };
        self.store.apply_event(&event, at).unwrap();
        let repository = self
            .store
            .repository_by_key(&found.root_key, at)
            .unwrap()
            .unwrap()
            .id;
        let beside = mirror::sync_checkout_within(
            &mut self.store,
            &self.folders,
            &repository,
            checkout,
            system_now(),
            Duration::from_secs(5),
            None,
        );
        (repository, beside.map(|w| w.project_dir))
    }

    /// What one conversation of a tool does in `checkout`, some minutes ago. The person sees every
    /// one of them.
    fn does(
        &mut self,
        checkout: &Path,
        (agent, conversation): (Agent, &str),
        minutes_ago: i64,
        what: HookEvent,
        prompt: Option<&str>,
    ) -> SessionRow {
        let found = local_core::repo_scan::find_git(checkout).unwrap();
        let at = system_now() - Millis::minutes(minutes_ago);
        self.seq += 1;
        let event = Event {
            root_key: found.root_key,
            repository_name: found.name,
            agent: api::Word(agent),
            external_id: conversation.into(),
            parent_id: None,
            event: api::Word(what),
            reason: (what == HookEvent::TurnFailed)
                .then_some(api::Word(rules::session::PauseReason::RateLimit)),
            attended: Some(true),
            at: at.0,
            seq: self.seq,
            paths: vec![],
            tool_digests: Vec::new(),
            title: None,
            repeat_key: None,
            ran_shell: false,
            carries_context: true,
            takes_waiting: true,
            transcript_path: None,
            prompt: prompt.map(Into::into),
            folder: Some(checkout.to_string_lossy().into_owned()),
            limit_resets_at: None,
            tool: None,
        };
        let done = self.store.apply_event(&event, at).unwrap();
        done.session.unwrap()
    }

    /// The links between sessions, and what rondun asks about them.
    fn links(&mut self) -> api::local::SessionLinks {
        let app = rules::actions::Surface::App;
        let summary =
            views::sessions_summary(&mut self.store, &self.folders, app, system_now()).unwrap();
        summary(&self.folders).links.unwrap()
    }

    /// The person says that the work of `from` went on in `to`.
    fn links_pair(&mut self, from: &SessionRow, to: &SessionRow) {
        let decision = api::local::LinkDecision {
            from: api::SessionId::new(&from.id),
            to: api::SessionId::new(&to.id),
            stopped_at: from.worked_at.into(),
            back_at: None,
            decision: rules::session_link::LinkState::Linked.into(),
            plan: None,
        };
        let app = rules::actions::Surface::App;
        let (store, folders) = (&mut self.store, &self.folders);
        let said = local_core::files::links::decide(store, folders, &decision, app, system_now());
        assert!(said.is_ok());
    }

    /// The agent's tool saves a file of the project.
    fn write_file(&mut self, repository: &str, path: &str, text: &str) {
        let session: String =
            rusqlite::Connection::open(self.folders.data().join(store::FILE_NAME))
                .unwrap()
                .query_row(
                    "SELECT id FROM sessions WHERE repository_id = ?1",
                    [repository],
                    |r| r.get(0),
                )
                .unwrap();
        let input = api::project::FileWriteInput {
            session: api::SessionHandle::new("h"),
            path: path.into(),
            project: None,
            text: text.into(),
            seen: None,
        };
        tools::file_write(
            &mut self.store,
            &self.folders,
            repository,
            &session,
            &input,
            system_now(),
        )
        .unwrap();
        let p = self.store.project_of(repository).unwrap().unwrap();
        settle(&self.folders.projects().join(&p.folder).join(path));
    }

    /// The core's rounds, until nothing is left to do.
    async fn rounds(&mut self) {
        for _ in 0..4 {
            for folder in self.project_folders() {
                let folder = self.folders.projects().join(folder);
                files_in(&folder)
                    .keys()
                    .filter(|path| !path.ends_with(".tmp"))
                    .for_each(|path| settle(&folder.join(path)));
            }
            self.look().await;
        }
    }

    /// One look of the core, which leaves a file that changed a moment ago for the next.
    async fn look(&self) {
        self.core.round(&mut Backoff::default()).await;
        self.core.files_round().await;
    }

    /// The folder of the repository's project here.
    fn folder(&mut self, repository: &str) -> PathBuf {
        let p = self.store.project_of(repository).unwrap().unwrap();
        self.folders.projects().join(p.folder)
    }

    fn project(&mut self, repository: &str) -> (String, Home) {
        let p = self.store.project_of(repository).unwrap().unwrap();
        (p.id, p.home)
    }

    fn project_folders(&self) -> Vec<String> {
        folders_in(self.folders.projects())
    }

    fn view(&mut self, project: &str) -> Value {
        let p = self.store.project(project).unwrap();
        let surface = rules::actions::Surface::App;
        let view = views::project_view(&mut self.store, &self.folders, &p, surface).unwrap();
        serde_json::to_value(view).unwrap()
    }

    fn share(&mut self, project: &str, team: &TeamId) {
        let body = api::project::ProjectShare { team: team.clone() };
        let surface = rules::actions::Surface::App;
        views::share(&mut self.store, &self.folders, project, &body, surface).unwrap();
    }

    /// The store as rondun 0.2.19 left it for a repository that joined its team after its first
    /// hook: in a project of this machine, in the first free folder.
    fn left_by_the_old_version(&mut self, repository: &str, folder: &str) -> String {
        if let Some(p) = self.store.project_of(repository).unwrap()
            && p.home != Home::Team
            && self.store.project_repositories(&p.id).unwrap() == [repository]
        {
            let _ = std::fs::remove_dir_all(self.folders.projects().join(&p.folder));
            self.store.delete_project(&p.id).unwrap();
        }
        let id = new_id();
        self.store.create_project(&id, "app", folder).unwrap();
        let db = rusqlite::Connection::open(self.folders.data().join(store::FILE_NAME)).unwrap();
        db.execute(
            "DELETE FROM project_repositories WHERE repository_id = ?1",
            [repository],
        )
        .unwrap();
        db.execute(
            "INSERT INTO project_repositories (repository_id, project_id) VALUES (?1, ?2)",
            [repository, &id],
        )
        .unwrap();
        let at = self.folders.projects().join(folder);
        std::fs::create_dir_all(&at).unwrap();
        let marker = serde_json::json!({"project": id, "name": "app"}).to_string();
        std::fs::write(at.join(".rondun-project"), marker).unwrap();
        id
    }
}

/// The files of a project on the server that aren't deleted, with their text.
fn there(fake: &FakeServer, project: &ProjectId) -> BTreeMap<String, String> {
    fake.project_files(project)
        .into_iter()
        .filter_map(|f| {
            let text = String::from_utf8(f.content?).unwrap();
            Some((f.path, text))
        })
        .collect()
}

fn texts(all: &[(&str, &str)]) -> BTreeMap<String, String> {
    all.iter()
        .map(|(path, text)| ((*path).into(), (*text).into()))
        .collect()
}

fn repository_there(fake: &FakeServer, root_key: &str) -> RepositoryId {
    fake.repositories()
        .into_iter()
        .find(|(_, _, key)| key == root_key)
        .map(|(id, ..)| id)
        .unwrap_or_else(|| panic!("{root_key} is on the server"))
}

/// A person's ways to take a repository out of its team.
#[derive(Clone, Copy, Debug)]
enum Leaves {
    /// `rondun leave`: the command's own write.
    Command,
    /// "Keep local only" in the app: the route of the core.
    App,
}

/// The core's route for the app, as a person in it asks.
fn ask_the_core(laptop: &Laptop, name: &str, repository: &str, body: Option<Value>) -> Value {
    let store = Store::open(&laptop.folders.data().join(store::FILE_NAME)).unwrap();
    let local = Arc::new(StoreLocal::new(store, system_now));
    local.keep_files_in(laptop.folders.clone());
    let routes = LocalRoutes {
        setup: Err("no settings files in this test".into()),
        facts: local,
        now: system_now,
    };
    let route = api::routes::route(name).unwrap();
    let answer = routes
        .answer(&ApiCall {
            method: route.method,
            path: &api::routes::fill(route.path, &[repository]),
            body: body.as_ref(),
            surface: rules::actions::Surface::App,
        })
        .expect("a route of the core");
    assert_eq!(answer.status, 200, "{}", answer.body);
    answer.body
}

fn leave(laptop: &mut Laptop, repository: &str, how: Leaves) {
    match how {
        Leaves::Command => {
            let left = laptop.store.leave(repository, system_now()).unwrap();
            assert_eq!(left.home, Home::Machine);
        }
        Leaves::App => {
            let left = ask_the_core(laptop, "local_repository_leave", repository, None);
            assert_eq!(left["repository"]["home"], "machine");
        }
    }
}

/// A person with their own workspace.
async fn person(fake: &FakeServer) -> (TestPerson, TeamId) {
    let ana = fake.add_person("ana");
    let workspace = fake.add_workspace(&ana);
    fake.name_team(&workspace, "Ana");
    (ana, workspace)
}

/// The project `app` on the server with a file in it, and its repository, which another machine of
/// the person brought there.
async fn on_another_machine(fake: &FakeServer, ana: &TestPerson, team: &TeamId) -> ProjectId {
    let mut other = Laptop::new(fake, ana);
    let checkout = other.repository("app", Some(APP));
    other.hook(&checkout);
    other.core.round(&mut Backoff::default()).await;
    let project = fake.add_project(team, "app");
    fake.set_repository_project(&repository_there(fake, APP_KEY), &project);
    fake.save_project_file(ana, &project, "plans/first.md", b"first", 0);
    project
}

/// The second machine keeps the project already, because the team's list names it. A repository of
/// it is seen for the first time: no other folder is made, not even until the server answers.
#[tokio::test]
async fn a_new_repository_makes_no_second_folder() {
    let fake = FakeServer::start().await;
    let (ana, workspace) = person(&fake).await;
    let project = on_another_machine(&fake, &ana, &workspace).await;
    let mut mini = Laptop::new(&fake, &ana);
    mini.rounds().await;
    assert_eq!(mini.project_folders(), ["app"]);

    let checkout = mini.repository("app", Some(APP));
    let (repo, told) = mini.hook(&checkout);
    assert_eq!(told, None, "nobody can say yet which folder it is");
    assert_eq!(mini.project_folders(), ["app"]);
    assert_eq!(mini.store.projects().unwrap().len(), 1);
    assert!(folders_in(&checkout.join(".rondun/files")).is_empty());

    // Each step the core takes from here on.
    for _ in 0..4 {
        mini.core.round(&mut Backoff::default()).await;
        assert_eq!(mini.project_folders(), ["app"]);
        mini.core.files_round().await;
        assert_eq!(mini.project_folders(), ["app"]);
        assert_eq!(mini.store.projects().unwrap().len(), 1);
    }
    let (_, told) = mini.hook(&checkout);
    assert_eq!(told, Some(checkout.join(".rondun/files/app")));
    assert_eq!(mini.project(&repo), (project.to_string(), Home::Team));
    assert_eq!(folders_in(&checkout.join(".rondun/files")), ["app"]);
    let beside = files_in(&checkout.join(".rondun/files/app"));
    assert_eq!(beside, texts(&[("plans/first.md", "first")]));
}

/// The core's rounds go on all day, each a few seconds after the one before. One in which nothing
/// happened changes nothing in the store, or the disk would be written to all day too.
#[tokio::test]
async fn a_round_with_nothing_new_writes_nothing() {
    let fake = FakeServer::start().await;
    let (ana, workspace) = person(&fake).await;
    on_another_machine(&fake, &ana, &workspace).await;
    let mut mini = Laptop::new(&fake, &ana);
    let checkout = mini.repository("app", Some(APP));
    mini.hook(&checkout);
    mini.rounds().await;
    mini.look().await;
    // This number moves for a connection when another one changed the store.
    let path = mini.folders.data().join(store::FILE_NAME);
    let looks = rusqlite::Connection::open(path).unwrap();
    let changes = || -> i64 {
        let sql = "PRAGMA data_version";
        looks.query_row(sql, [], |r| r.get(0)).unwrap()
    };
    let before = changes();
    for _ in 0..3 {
        mini.look().await;
        assert_eq!(changes(), before);
    }
    // It does move: a file is saved.
    let file = mini.folders.projects().join("app/plans/second.md");
    save(&file, "second");
    mini.rounds().await;
    assert_ne!(changes(), before);
}

/// The same on a machine that has never heard the team's list: the repository, the project and the
/// answer come in the same round.
#[tokio::test]
async fn a_new_machine_makes_one_folder() {
    let fake = FakeServer::start().await;
    let (ana, workspace) = person(&fake).await;
    let project = on_another_machine(&fake, &ana, &workspace).await;
    let mut mini = Laptop::new(&fake, &ana);
    let checkout = mini.repository("app", Some(APP));
    let (repo, _) = mini.hook(&checkout);
    mini.rounds().await;
    assert_eq!(mini.project_folders(), ["app"]);
    assert_eq!(mini.project(&repo), (project.to_string(), Home::Team));
    let (_, told) = mini.hook(&checkout);
    assert_eq!(told, Some(checkout.join(".rondun/files/app")));
}

/// An agent saves its plan before the server answered: it arrives in the team's project, under
/// one folder.
#[tokio::test]
async fn a_plan_saved_before_the_answer_goes_to_the_teams_project() {
    let fake = FakeServer::start().await;
    let (ana, workspace) = person(&fake).await;
    let project = on_another_machine(&fake, &ana, &workspace).await;
    for knows_the_list in [false, true] {
        let mut mini = Laptop::new(&fake, &ana);
        if knows_the_list {
            mini.rounds().await;
        }
        let checkout = mini.repository("app", Some(APP));
        let (repo, _) = mini.hook(&checkout);
        let name = format!("plans/second-{knows_the_list}.md");
        mini.write_file(&repo, &name, "second");
        // The answer to the first question gets lost.
        fake.lose_answer_once("repository_project_set");
        mini.rounds().await;
        mini.rounds().await;
        assert_eq!(mini.project(&repo), (project.to_string(), Home::Team));
        assert_eq!(there(&fake, &project).get(&name).unwrap(), "second");
        assert_eq!(
            mini.project_folders().len(),
            1,
            "{:?}",
            mini.project_folders()
        );
        let folder = mini.folder(&repo);
        assert_eq!(files_in(&folder), there(&fake, &project));
        assert!(fake.surfaces("project_file_delete").is_empty());
    }
}

/// Nobody answers for longer than a hook waits: a folder is named, and an agent works in it. Then
/// the server answers. Everything goes to the team's project, also what the agent, which knows the
/// old folder only, still writes there.
#[tokio::test]
async fn what_was_saved_offline_joins_and_so_does_what_comes_later() {
    let fake = FakeServer::start().await;
    let (ana, workspace) = person(&fake).await;
    let project = on_another_machine(&fake, &ana, &workspace).await;
    let mut mini = Laptop::new(&fake, &ana);
    mini.rounds().await;
    fake.set_reachable(false);
    let checkout = mini.repository("app", Some(APP));
    let long_ago = system_now() - Millis(120_000);
    mini.hook_at(&checkout, long_ago);
    let (repo, told) = mini.hook(&checkout);
    let told = told.expect("a folder is named after a while");
    save(&told.join("plans/offline.md"), "offline");
    mini.hook(&checkout);
    // What the system leaves in a folder it shows.
    let shown = mini.folder(&repo);
    std::fs::write(shown.join(".DS_Store"), "x").unwrap();
    std::fs::write(told.join(".DS_Store"), "x").unwrap();
    mini.rounds().await;
    assert_eq!(mini.project(&repo).1, Home::Machine);

    fake.set_reachable(true);
    for _ in 0..3 {
        mini.rounds().await;
    }
    assert_eq!(mini.project(&repo), (project.to_string(), Home::Team));
    let both = texts(&[("plans/first.md", "first"), ("plans/offline.md", "offline")]);
    assert_eq!(there(&fake, &project), both);
    assert_eq!(mini.project_folders(), ["app"]);
    assert_eq!(folders_in(&checkout.join(".rondun/files")), ["app"]);

    // The agent goes on in the folder it was told, and one more file under a name that is taken.
    save(&told.join("plans/later.md"), "later");
    save(&told.join("plans/first.md"), "another first");
    let old = mini.folders.projects().join(told.file_name().unwrap());
    save(&old.join("notes.md"), "notes");
    mini.rounds().await;
    mini.rounds().await;
    let all = there(&fake, &project);
    assert_eq!(all.get("plans/later.md").unwrap(), "later");
    assert_eq!(all.get("notes.md").unwrap(), "notes");
    assert_eq!(all.get("plans/first.md").unwrap(), "first", "not replaced");
    assert!(all.values().any(|text| text == "another first"), "{all:?}");
    assert_eq!(mini.project_folders(), ["app"]);
    assert_eq!(folders_in(&checkout.join(".rondun/files")), ["app"]);
}

/// A pair as rondun 0.2.19 left it: the team's project in one folder, and the repository in an
/// empty one that only this machine has.
#[tokio::test]
async fn an_empty_second_folder_goes_by_itself() {
    let fake = FakeServer::start().await;
    let (ana, workspace) = person(&fake).await;
    let project = on_another_machine(&fake, &ana, &workspace).await;
    let mut mini = Laptop::new(&fake, &ana);
    mini.rounds().await;
    let checkout = mini.repository("app", Some(APP));
    let (repo, _) = mini.hook(&checkout);
    mini.rounds().await;
    let old = mini.left_by_the_old_version(&repo, "app-2");
    // What the system leaves in a folder it shows.
    std::fs::write(mini.folders.projects().join("app-2/.DS_Store"), "x").unwrap();
    std::fs::create_dir_all(checkout.join(".rondun/files/app-2")).unwrap();
    assert_eq!(mini.project_folders(), ["app", "app-2"]);
    mini.rounds().await;
    assert_eq!(mini.project(&repo), (project.to_string(), Home::Team));
    assert_eq!(mini.project_folders(), ["app"]);
    assert_eq!(folders_in(&checkout.join(".rondun/files")), ["app"]);
    assert!(mini.store.project(&old).is_err());
    let (_, told) = mini.hook(&checkout);
    assert_eq!(told, Some(checkout.join(".rondun/files/app")));
}

/// The second folder isn't quite empty: it has folders with nothing in them, or its files went, as
/// when an agent moves them to the folder it was told. Nobody misses any of it, so it goes too.
#[tokio::test]
async fn a_second_folder_with_no_file_left_in_it_goes_by_itself() {
    let fake = FakeServer::start().await;
    let (ana, workspace) = person(&fake).await;
    let project = on_another_machine(&fake, &ana, &workspace).await;
    for had_a_file in [false, true] {
        let mut mini = Laptop::new(&fake, &ana);
        mini.rounds().await;
        let checkout = mini.repository("app", Some(APP));
        let (repo, _) = mini.hook(&checkout);
        mini.rounds().await;
        let old = mini.left_by_the_old_version(&repo, "app-2");
        let folder = mini.folders.projects().join("app-2");
        let beside = checkout.join(".rondun/files/app-2");
        if had_a_file {
            save(&folder.join("plan.md"), "plan");
            mini.rounds().await;
            assert_eq!(files_in(&beside), texts(&[("plan.md", "plan")]));
            assert_eq!(mini.view(&old)["counts"]["files"], 1);
            // Moved by an agent that was told so.
            let to = checkout.join(".rondun/files/app/plan-of-mine.md");
            std::fs::rename(beside.join("plan.md"), to).unwrap();
        } else {
            for place in [&folder, &beside] {
                std::fs::create_dir_all(place.join("personal/plans")).unwrap();
            }
        }
        mini.rounds().await;
        assert_eq!(mini.project(&repo), (project.to_string(), Home::Team));
        assert_eq!(mini.project_folders(), ["app"], "had a file: {had_a_file}");
        assert_eq!(folders_in(&checkout.join(".rondun/files")), ["app"]);
        assert!(mini.store.project(&old).is_err());
    }
}

/// A file that was deleted in the second folder is no file that waits to be sent, while another
/// one keeps the folder there.
#[tokio::test]
async fn a_file_that_went_before_it_was_sent_waits_for_nothing() {
    let fake = FakeServer::start().await;
    let (ana, _) = person(&fake).await;
    let mut mini = Laptop::new(&fake, &ana);
    mini.signed_in.store(false, Ordering::SeqCst);
    let checkout = mini.repository("app", Some(APP));
    let (repo, _) = mini.hook(&checkout);
    let folder = mini.folder(&repo);
    for name in ["one.md", "two.md"] {
        save(&folder.join(name), name);
    }
    mini.rounds().await;
    let project = mini.project(&repo).0;
    assert_eq!(mini.view(&project)["counts"]["pending"], 2);
    std::fs::remove_file(folder.join("one.md")).unwrap();
    mini.rounds().await;
    assert_eq!(files_in(&folder), texts(&[("two.md", "two.md")]));
    assert_eq!(mini.view(&project)["counts"]["pending"], 1);
}

/// The second folder went, and a program that was stopped in the middle of it left a part of it: a
/// folder with nothing in it, or a file of rondun's own that it had begun to write. That goes at a
/// later round, whether the project had joined another one or had nothing in it.
#[tokio::test]
async fn what_a_stopped_program_left_of_a_folder_goes_later() {
    let fake = FakeServer::start().await;
    let (ana, workspace) = person(&fake).await;
    on_another_machine(&fake, &ana, &workspace).await;
    for how in ["cleared", "joined"] {
        let mut mini = Laptop::new(&fake, &ana);
        mini.rounds().await;
        let checkout = mini.repository("app", Some(APP));
        let (repo, _) = mini.hook(&checkout);
        mini.rounds().await;
        mini.left_by_the_old_version(&repo, "app-2");
        mini.rounds().await;
        assert_eq!(mini.project_folders(), ["app"]);
        let db = rusqlite::Connection::open(mini.folders.data().join(store::FILE_NAME)).unwrap();
        let known = db
            .execute(
                "UPDATE gone_folders SET how = ?1,
                   project_id = CASE WHEN ?1 = 'joined' THEN ?2 END,
                   repository_id = CASE WHEN ?1 = 'cleared' THEN repository_id END
                  WHERE folder = 'app-2'",
                [how, &mini.project(&repo).0],
            )
            .unwrap();
        assert_eq!(known, 1);

        let places = [
            mini.folders.projects().join("app-2"),
            checkout.join(".rondun/files/app-2"),
        ];
        for place in &places {
            std::fs::create_dir_all(place.join("notes/old")).unwrap();
            let begun = place.join("plans/.first.md.4242-0.tmp");
            save(&begun, "fir");
            let long_ago = SystemTime::now() - Duration::from_secs(120);
            let file = std::fs::File::options().write(true).open(&begun).unwrap();
            file.set_modified(long_ago).unwrap();
        }
        mini.rounds().await;
        assert_eq!(mini.project_folders(), ["app"], "{how}");
        assert_eq!(
            folders_in(&checkout.join(".rondun/files")),
            ["app"],
            "{how}"
        );
        assert_eq!(mini.store.projects().unwrap().len(), 1, "{how}");
    }
}

/// The empty second folder went while an agent worked that was told it, and the agent saves there
/// once more. The file isn't lost and goes to nobody: the folder is a project of this machine
/// again, which says where its repository is, and a person's yes moves the file there.
#[tokio::test]
async fn what_is_written_in_a_folder_that_went_can_be_shared() {
    let fake = FakeServer::start().await;
    let (ana, workspace) = person(&fake).await;
    let project = on_another_machine(&fake, &ana, &workspace).await;
    for in_the_checkout in [true, false] {
        let mut mini = Laptop::new(&fake, &ana);
        mini.rounds().await;
        let checkout = mini.repository("app", Some(APP));
        let (repo, _) = mini.hook(&checkout);
        mini.rounds().await;
        mini.left_by_the_old_version(&repo, "app-2");
        mini.rounds().await;
        assert_eq!(mini.project_folders(), ["app"]);

        let folder = mini.folders.projects().join("app-2");
        let beside = checkout.join(".rondun/files/app-2");
        let text = format!("late {in_the_checkout}");
        let path = format!("plans/late-{in_the_checkout}.md");
        let told = if in_the_checkout { &beside } else { &folder };
        save(&told.join(&path), &text);
        mini.rounds().await;
        let late = texts(&[(&path, &text)]);
        assert_eq!(files_in(&folder), late);
        assert_eq!(files_in(&beside), late);
        assert_eq!(mini.project(&repo), (project.to_string(), Home::Team));
        assert!(!there(&fake, &project).contains_key(&path));
        assert!(!fake.any_body_holds(text.as_bytes()));
        let all = mini.store.projects().unwrap();
        let again = all.iter().find(|p| p.folder == "app-2").unwrap();
        assert_eq!(again.home, Home::Machine);
        let view = mini.view(&again.id);
        assert_eq!(view["repository_now_in"]["id"], project.as_str());
        assert_eq!(view["share_to"]["id"], workspace.as_str());

        mini.share(&again.id, &workspace);
        for _ in 0..3 {
            mini.rounds().await;
        }
        assert_eq!(there(&fake, &project)[&path], text);
        assert_eq!(mini.project_folders(), ["app"]);
        assert_eq!(folders_in(&checkout.join(".rondun/files")), ["app"]);
    }
}

/// Somebody gives the repository another project of the team, on the web, while an agent works that
/// was told the first one's folder. What it still saves there goes where it was told it would: to
/// the first project, which the team still has, whether it has another repository here or not.
#[tokio::test]
async fn what_is_written_in_the_folder_a_repository_left_is_not_lost() {
    for has_another in [true, false] {
        let fake = FakeServer::start().await;
        let (ana, workspace) = person(&fake).await;
        let first = on_another_machine(&fake, &ana, &workspace).await;
        let mut mini = Laptop::new(&fake, &ana);
        mini.rounds().await;
        let checkout = mini.repository("app", Some(APP));
        let (repo, _) = mini.hook(&checkout);
        mini.rounds().await;
        assert_eq!(mini.project(&repo), (first.to_string(), Home::Team));
        if has_another {
            let web = mini.repository("web", Some("https://github.com/acme/web.git"));
            mini.hook(&web);
            mini.core.round(&mut Backoff::default()).await;
            let there = repository_there(&fake, "github.com/acme/web");
            fake.set_repository_project(&there, &first);
            mini.rounds().await;
        }
        let told = checkout.join(".rondun/files/app");
        assert!(told.is_dir());

        let second = fake.add_project(&workspace, "second");
        fake.set_repository_project(&repository_there(&fake, APP_KEY), &second);
        mini.rounds().await;
        assert_eq!(mini.project(&repo), (second.to_string(), Home::Team));
        save(&told.join("plans/late.md"), "late");
        mini.rounds().await;
        assert!(!there(&fake, &second).contains_key("plans/late.md"));
        let kept = mini.folders.projects().join("app/plans/late.md");
        assert_eq!(std::fs::read_to_string(kept).unwrap(), "late");
        assert_eq!(there(&fake, &first)["plans/late.md"], "late");
        assert!(!told.exists(), "its copies here are nobody's");
        assert_eq!(mini.store.project(first.as_str()).unwrap().home, Home::Team);
    }
}

/// Files are in the folder that only this machine has, and the person is told where the repository
/// is. Somebody then moves the repository on the web, more than once and back again: what the
/// person is told goes with it, and their yes brings the files to where it is then.
#[tokio::test]
async fn files_left_here_are_told_wherever_their_repository_goes() {
    let fake = FakeServer::start().await;
    let (ana, workspace) = person(&fake).await;
    let first = on_another_machine(&fake, &ana, &workspace).await;
    let mut mini = Laptop::new(&fake, &ana);
    mini.rounds().await;
    let checkout = mini.repository("app", Some(APP));
    let (repo, _) = mini.hook(&checkout);
    mini.rounds().await;
    let old = mini.left_by_the_old_version(&repo, "app-2");
    save(&mini.folders.projects().join("app-2/plans/mine.md"), "mine");
    mini.rounds().await;

    let second = fake.add_project(&workspace, "second");
    let third = fake.add_project(&workspace, "third");
    let there_id = repository_there(&fake, APP_KEY);
    for now_in in [&first, &second, &third, &first, &second] {
        fake.set_repository_project(&there_id, now_in);
        mini.rounds().await;
        assert_eq!(mini.project(&repo), (now_in.to_string(), Home::Team));
        let view = mini.view(&old);
        assert_eq!(view["repository_now_in"]["id"], now_in.as_str());
        assert_eq!(view["share_to"]["id"], workspace.as_str());
        assert!(!fake.any_body_holds(b"mine"), "nobody said yes yet");
    }

    mini.share(&old, &workspace);
    for _ in 0..3 {
        mini.rounds().await;
    }
    assert_eq!(there(&fake, &second)["plans/mine.md"], "mine");
    assert!(!there(&fake, &first).contains_key("plans/mine.md"));
    assert_eq!(mini.project_folders(), ["app", "second", "third"]);
}

/// The web moves the only repository of this machine out of a team's project and back again. The
/// team has both projects all the time, so each keeps its folder and its name.
#[tokio::test]
async fn a_project_the_team_still_has_keeps_its_folder() {
    let fake = FakeServer::start().await;
    let (ana, workspace) = person(&fake).await;
    let first = on_another_machine(&fake, &ana, &workspace).await;
    let mut mini = Laptop::new(&fake, &ana);
    mini.rounds().await;
    let checkout = mini.repository("app", Some(APP));
    let (repo, _) = mini.hook(&checkout);
    mini.rounds().await;
    let second = fake.add_project(&workspace, "second");
    let there_id = repository_there(&fake, APP_KEY);
    for (n, now_in) in [&second, &first].into_iter().cycle().take(14).enumerate() {
        fake.set_repository_project(&there_id, now_in);
        mini.rounds().await;
        assert_eq!(mini.project(&repo), (now_in.to_string(), Home::Team));
        assert_eq!(mini.project_folders(), ["app", "second"], "move {n}");
        let projects = mini.store.projects().unwrap();
        let all: Vec<_> = projects.iter().map(|p| (p.id.as_str(), p.home)).collect();
        let kept = [(first.as_str(), Home::Team), (second.as_str(), Home::Team)];
        assert_eq!(all, kept, "move {n}");
        let folder = mini.folders.projects().join("app");
        assert_eq!(files_in(&folder), texts(&[("plans/first.md", "first")]));
    }
}

/// A project of the team is only this machine's, as an older rondun left it when the web took its
/// repository out while something in it wasn't sent. The team still has it. So it is the team's
/// again, and what is saved in it goes there; only what was saved meanwhile waits for a person's
/// yes, also when it is changed again, and the person is told.
#[tokio::test]
async fn a_project_the_team_has_is_the_teams_again() {
    let fake = FakeServer::start().await;
    let (ana, workspace) = person(&fake).await;
    let first = on_another_machine(&fake, &ana, &workspace).await;
    let mut mini = Laptop::new(&fake, &ana);
    mini.rounds().await;
    let checkout = mini.repository("app", Some(APP));
    let (repo, _) = mini.hook(&checkout);
    mini.rounds().await;
    let folder = mini.folder(&repo);
    let leave = rules::project::ProjectHomeMove::Leave;
    mini.store
        .project_home(first.as_str(), leave, None)
        .unwrap();
    save(&folder.join("plans/mine.md"), "mine");
    save(&folder.join("personal/notes.md"), "notes");
    // Saved a moment ago: a scan leaves such a file for the next one.
    mini.core.files_round().await;
    std::fs::write(folder.join("plans/now.md"), "just now").unwrap();
    mini.core.files_round().await;
    for _ in 0..2 {
        mini.rounds().await;
    }

    assert_eq!(mini.project(&repo), (first.to_string(), Home::Team));
    assert_eq!(mini.project_folders(), ["app"]);
    let all = texts(&[
        ("personal/notes.md", "notes"),
        ("plans/first.md", "first"),
        ("plans/mine.md", "mine"),
        ("plans/now.md", "just now"),
    ]);
    assert_eq!(files_in(&folder), all, "the team's file is here again");
    save(&folder.join("plans/mine.md"), "mine, changed");
    save(&folder.join("plans/new.md"), "new");
    mini.rounds().await;
    let sent = texts(&[("plans/first.md", "first"), ("plans/new.md", "new")]);
    assert_eq!(there(&fake, &first), sent, "what is saved now goes there");
    for unsent in ["mine", "notes", "just now"] {
        assert!(!fake.any_body_holds(unsent.as_bytes()), "{unsent}");
    }
    let view = mini.view(first.as_str());
    assert_eq!(view["home"], "team");
    assert_eq!(view["counts"]["held_back"], 3);
    assert_eq!(view["share_to"]["id"], workspace.as_str());

    mini.share(first.as_str(), &workspace);
    mini.rounds().await;
    let mut all = there(&fake, &first);
    assert_eq!(all.remove("plans/mine.md").unwrap(), "mine, changed");
    assert_eq!(all.remove("personal/notes.md").unwrap(), "notes");
    assert_eq!(all.remove("plans/now.md").unwrap(), "just now");
    assert_eq!(all, sent);
    let view = mini.view(first.as_str());
    assert_eq!(view["counts"]["held_back"], 0);
    assert!(view["share_to"].is_null());
}

/// A person takes a repository out of its team, with the command or in the app. What is saved,
/// changed, copied or deleted in its project from then on stays on this machine, whatever its
/// content, until the person says yes: they were told that the repository is at home here. The
/// team's changes still come. The one yes sends it all, and what is saved later goes by itself.
#[tokio::test]
async fn what_is_saved_after_a_repository_left_its_team_waits() {
    for how in [Leaves::Command, Leaves::App] {
        let fake = FakeServer::start().await;
        let (ana, workspace) = person(&fake).await;
        let first = on_another_machine(&fake, &ana, &workspace).await;
        let mut mini = Laptop::new(&fake, &ana);
        mini.rounds().await;
        let checkout = mini.repository("app", Some(APP));
        let (repo, _) = mini.hook(&checkout);
        mini.rounds().await;
        let folder = mini.folder(&repo);
        save(&folder.join("plans/before.md"), "before");
        save(&folder.join("plans/goes.md"), "it goes");
        mini.rounds().await;
        let shared = texts(&[
            ("plans/before.md", "before"),
            ("plans/first.md", "first"),
            ("plans/goes.md", "it goes"),
        ]);
        assert_eq!(there(&fake, &first), shared, "{how:?}: in the team it goes");

        leave(&mut mini, &repo, how);
        save(&folder.join("plans/after.md"), "after it left");
        save(&folder.join("plans/before.md"), "before, changed later");
        save(&folder.join("personal/notes.md"), "notes of its own");
        save(&folder.join("plans/empty.md"), "");
        save(&folder.join("plans/copy.md"), "first");
        std::fs::remove_file(folder.join("plans/goes.md")).unwrap();
        mini.write_file(&repo, "plans/by-a-tool.md", "said by an agent");
        mini.rounds().await;
        mini.rounds().await;

        assert_eq!(there(&fake, &first), shared, "{how:?}: nothing goes");
        for unsent in [
            "after it left",
            "changed later",
            "notes of its own",
            "said by",
        ] {
            assert!(!fake.any_body_holds(unsent.as_bytes()), "{how:?}: {unsent}");
        }
        assert_eq!(mini.project(&repo), (first.to_string(), Home::Team));
        assert_eq!(mini.project_folders(), ["app"], "{how:?}: no second folder");
        let view = mini.view(first.as_str());
        assert_eq!(view["sending"], "asks_first");
        assert_eq!(view["counts"]["held_back"], 7);
        assert_eq!(view["counts"]["pending"], 0);
        assert_eq!(view["share_to"]["id"], workspace.as_str());
        // Put back as the team has it, a file has nothing that could wait.
        save(&folder.join("plans/before.md"), "before");
        save(&folder.join("plans/goes.md"), "it goes");
        mini.rounds().await;
        assert_eq!(mini.view(first.as_str())["counts"]["held_back"], 5);
        save(&folder.join("plans/before.md"), "before, changed later");
        std::fs::remove_file(folder.join("plans/goes.md")).unwrap();
        fake.save_project_file(&ana, &first, "plans/theirs.md", b"a teammate's", 0);
        mini.rounds().await;
        assert_eq!(files_in(&folder)["plans/theirs.md"], "a teammate's");
        assert!(there(&fake, &first).contains_key("plans/goes.md"));

        mini.share(first.as_str(), &workspace);
        mini.rounds().await;
        save(&folder.join("plans/later.md"), "after the yes");
        mini.rounds().await;
        let all = texts(&[
            ("personal/notes.md", "notes of its own"),
            ("plans/after.md", "after it left"),
            ("plans/before.md", "before, changed later"),
            ("plans/by-a-tool.md", "said by an agent"),
            ("plans/copy.md", "first"),
            ("plans/empty.md", ""),
            ("plans/first.md", "first"),
            ("plans/later.md", "after the yes"),
            ("plans/theirs.md", "a teammate's"),
        ]);
        assert_eq!(there(&fake, &first), all, "{how:?}: after the yes");
        assert_eq!(files_in(&folder), all);
        let view = mini.view(first.as_str());
        assert_eq!(view["sending"], "by_itself");
        assert_eq!(view["counts"]["held_back"], 0);
        assert!(view["share_to"].is_null());
    }
}

/// The repository is in its team again: what is saved from then on goes there. What was saved
/// while it was out waits on, under any name, because nobody said yes to that.
#[tokio::test]
async fn a_repository_that_is_back_sends_again_but_not_what_waited() {
    let fake = FakeServer::start().await;
    let (ana, workspace) = person(&fake).await;
    let first = on_another_machine(&fake, &ana, &workspace).await;
    let mut mini = Laptop::new(&fake, &ana);
    mini.rounds().await;
    let checkout = mini.repository("app", Some(APP));
    let (repo, _) = mini.hook(&checkout);
    mini.rounds().await;
    let folder = mini.folder(&repo);
    leave(&mut mini, &repo, Leaves::App);
    save(&folder.join("plans/out.md"), "saved while it was out");
    std::fs::remove_file(folder.join("plans/first.md")).unwrap();
    mini.rounds().await;

    let body = serde_json::json!({"team": workspace.as_str(), "share_project": true});
    ask_the_core(&mini, "local_repository_join", &repo, Some(body));
    mini.rounds().await;
    std::fs::rename(folder.join("plans/out.md"), folder.join("plans/out-2.md")).unwrap();
    save(&folder.join("plans/back.md"), "saved when it was back");
    mini.rounds().await;
    let there_now = texts(&[
        ("plans/back.md", "saved when it was back"),
        ("plans/first.md", "first"),
    ]);
    assert_eq!(there(&fake, &first), there_now);
    assert!(!fake.any_body_holds(b"saved while it was out"));
    let view = mini.view(first.as_str());
    assert_eq!(view["sending"], "by_itself");
    assert_eq!(view["counts"]["held_back"], 2);
    assert_eq!(view["share_to"]["id"], workspace.as_str());

    mini.share(first.as_str(), &workspace);
    mini.rounds().await;
    let all = texts(&[
        ("plans/back.md", "saved when it was back"),
        ("plans/out-2.md", "saved while it was out"),
    ]);
    assert_eq!(there(&fake, &first), all);
    assert_eq!(files_in(&folder), all);
}

/// Two repositories are in one project of a team and one of them leaves: the files are the other
/// one's too, so they go on to the team. When that one leaves as well, they wait.
#[tokio::test]
async fn a_project_goes_on_while_another_repository_of_it_is_in_the_team() {
    let fake = FakeServer::start().await;
    let (ana, workspace) = person(&fake).await;
    let first = on_another_machine(&fake, &ana, &workspace).await;
    let mut mini = Laptop::new(&fake, &ana);
    mini.rounds().await;
    let mut ids = Vec::new();
    for name in ["app", "web"] {
        let at = mini.repository(name, Some(&format!("https://github.com/acme/{name}.git")));
        ids.push(mini.hook(&at).0);
        mini.core.round(&mut Backoff::default()).await;
        let key = format!("github.com/acme/{name}");
        fake.set_repository_project(&repository_there(&fake, &key), &first);
        mini.rounds().await;
    }
    for id in &ids {
        assert_eq!(mini.project(id), (first.to_string(), Home::Team));
    }
    let folder = mini.folder(&ids[0]);
    leave(&mut mini, &ids[0], Leaves::Command);
    save(&folder.join("plans/one.md"), "one is left");
    mini.rounds().await;
    assert_eq!(mini.view(first.as_str())["sending"], "by_itself");
    assert_eq!(there(&fake, &first)["plans/one.md"], "one is left");

    leave(&mut mini, &ids[1], Leaves::Command);
    save(&folder.join("plans/none.md"), "none is left");
    mini.rounds().await;
    assert_eq!(mini.view(first.as_str())["sending"], "asks_first");
    assert!(!there(&fake, &first).contains_key("plans/none.md"));
    assert!(!fake.any_body_holds(b"none is left"));
}

/// What waits for a person's yes waits under another name too: renamed, renamed again, copied and
/// the first deleted, moved to another folder, in the project's folder or in its copy beside a
/// checkout, or saved by an agent's tool. The same yes sends it all.
#[tokio::test]
async fn what_waits_for_a_yes_waits_under_another_name() {
    let fake = FakeServer::start().await;
    let (ana, workspace) = person(&fake).await;
    let first = on_another_machine(&fake, &ana, &workspace).await;
    let mut mini = Laptop::new(&fake, &ana);
    mini.rounds().await;
    let checkout = mini.repository("app", Some(APP));
    let (repo, _) = mini.hook(&checkout);
    mini.rounds().await;
    let folder = mini.folder(&repo);
    let leave = rules::project::ProjectHomeMove::Leave;
    mini.store
        .project_home(first.as_str(), leave, None)
        .unwrap();
    let texts_here = ["renamed", "copied", "moved", "beside", "told"];
    for text in texts_here {
        save(&folder.join(format!("plans/{text}.md")), text);
    }
    for _ in 0..2 {
        mini.rounds().await;
    }
    assert_eq!(mini.project(&repo), (first.to_string(), Home::Team));
    let beside = checkout.join(".rondun/files/app");
    assert_eq!(files_in(&beside)["plans/beside.md"], "beside");

    let rename = |dir: &Path, from: &str, to: &str| {
        let to = dir.join(to);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::rename(dir.join(from), to).unwrap();
    };
    rename(&folder, "plans/renamed.md", "plans/other.md");
    save(&folder.join("plans/copy.md"), "copied");
    rename(&folder, "plans/moved.md", "notes/old/moved.md");
    rename(&beside, "plans/beside.md", "plans/beside-2.md");
    mini.write_file(&repo, "plans/by-a-tool.md", "told");
    mini.rounds().await;
    rename(&folder, "plans/other.md", "other.md");
    std::fs::remove_file(folder.join("plans/copied.md")).unwrap();
    mini.rounds().await;
    rename(&folder, "plans/copy.md", "plans/copy-2.md");
    save(&folder.join("plans/new.md"), "new");
    mini.rounds().await;

    let sent = texts(&[("plans/first.md", "first"), ("plans/new.md", "new")]);
    assert_eq!(there(&fake, &first), sent);
    for text in texts_here {
        assert!(!fake.any_body_holds(text.as_bytes()), "{text}");
    }
    let view = mini.view(first.as_str());
    assert_eq!(view["counts"]["held_back"], 6);
    assert_eq!(view["share_to"]["id"], workspace.as_str());

    mini.share(first.as_str(), &workspace);
    mini.rounds().await;
    let all = texts(&[
        ("notes/old/moved.md", "moved"),
        ("other.md", "renamed"),
        ("plans/beside-2.md", "beside"),
        ("plans/by-a-tool.md", "told"),
        ("plans/copy-2.md", "copied"),
        ("plans/first.md", "first"),
        ("plans/new.md", "new"),
        ("plans/told.md", "told"),
    ]);
    assert_eq!(there(&fake, &first), all);
    assert_eq!(files_in(&folder), all);
}

/// The person links two sessions that worked on a plan that waits for their yes. The team hears of
/// the link, and nothing of the plan: not its text, its name or its id. Once they said yes, the
/// team is told which plan went along.
#[tokio::test]
async fn a_link_says_nothing_of_a_plan_that_waits_for_a_yes() {
    let fake = FakeServer::start().await;
    let (ana, workspace) = person(&fake).await;
    let first = on_another_machine(&fake, &ana, &workspace).await;
    let mut mini = Laptop::new(&fake, &ana);
    mini.rounds().await;
    let checkout = mini.repository("app", Some(APP));
    let (repo, _) = mini.hook(&checkout);
    mini.rounds().await;
    let folder = mini.folder(&repo);
    let leave = rules::project::ProjectHomeMove::Leave;
    mini.store
        .project_home(first.as_str(), leave, None)
        .unwrap();
    save(&folder.join("plans/quiet.md"), "# Leave the market\n");
    for _ in 0..2 {
        mini.rounds().await;
    }
    let go = Some("Build plans/quiet.md");
    let claude = (Agent::ClaudeCode, "claude");
    mini.does(&checkout, claude, 30, HookEvent::Prompt, go);
    let old = mini.does(&checkout, claude, 29, HookEvent::TurnFailed, None);
    let new = mini.does(
        &checkout,
        (Agent::Codex, "codex"),
        5,
        HookEvent::Prompt,
        Some("Go on"),
    );
    mini.links_pair(&old, &new);
    for _ in 0..2 {
        mini.store.queue_links(system_now()).unwrap();
        mini.rounds().await;
    }
    let ids = (api::SessionId::new(&old.id), api::SessionId::new(&new.id));
    assert_eq!(fake.linked(), std::slice::from_ref(&ids));
    let plans = mini.store.linked_plans(&new.id).unwrap();
    let plan = plans[0].file.clone();
    assert_eq!(mini.store.file(&plan).unwrap().path, "plans/quiet.md");
    for unsaid in ["Leave the market", "quiet.md", &plan] {
        assert!(!fake.any_body_holds(unsaid.as_bytes()), "{unsaid}");
    }
    assert_eq!(fake.linked_plan(&ids.0, &ids.1), None);
    let shown = mini.links().links.remove(0);
    assert_eq!(shown.to.title.as_deref(), Some("Leave the market"), "here");

    mini.share(first.as_str(), &workspace);
    mini.rounds().await;
    mini.store.queue_links(system_now()).unwrap();
    mini.rounds().await;
    let named = fake.linked_plan(&ids.0, &ids.1);
    let plan = mini.store.linked_plans(&new.id).unwrap()[0].file.clone();
    assert_eq!(named.unwrap().as_str(), plan);
    assert!(!mini.store.queue_links(system_now()).unwrap(), "said once");
}

/// A file that waits for a person's yes changes twice between two looks of the core, or is still
/// being saved at the look. Its copy, and the file itself under a new name, wait whatever text of it
/// they hold. What never waited goes to the team at the same look.
#[tokio::test]
async fn what_waits_waits_while_it_is_being_saved() {
    let fake = FakeServer::start().await;
    let (ana, workspace) = person(&fake).await;
    let first = on_another_machine(&fake, &ana, &workspace).await;
    let mut mini = Laptop::new(&fake, &ana);
    mini.rounds().await;
    let checkout = mini.repository("app", Some(APP));
    let (repo, _) = mini.hook(&checkout);
    mini.rounds().await;
    let folder = mini.folder(&repo);
    save(&folder.join("plans/team.md"), "the team has this plan");
    mini.rounds().await;
    let leave = rules::project::ProjectHomeMove::Leave;
    mini.store
        .project_home(first.as_str(), leave, None)
        .unwrap();
    let names = ["saved", "twice", "script", "renamed", "going"];
    for name in names {
        let text = format!("{name} waits here");
        save(&folder.join(format!("plans/{name}.md")), &text);
    }
    for _ in 0..2 {
        mini.rounds().await;
    }
    assert_eq!(mini.view(first.as_str())["counts"]["held_back"], 5);

    let at = |name: &str| folder.join(format!("plans/{name}.md"));
    // Saved again and again with one text, and copied.
    save(&at("saved-copy"), "saved: quite another text");
    std::fs::write(at("saved"), "saved: quite another text").unwrap();
    // Copied between two edits.
    save(&at("twice-copy"), "twice waits here, two");
    std::fs::write(at("twice"), "twice waits here, two and three").unwrap();
    // A script that keeps the last text beside each of its edits, as `sed -i.orig` does.
    save(
        &folder.join("plans/script.md.orig"),
        "script waits here 1 2",
    );
    save(&at("script"), "script waits here 1 2 3");
    // Another name and another text at once, and one more edit after the look.
    std::fs::remove_file(at("renamed")).unwrap();
    save(&at("renamed-2"), "renamed waits here, under another name");
    std::fs::remove_file(at("going")).unwrap();
    std::fs::write(at("going-2"), "going waits here, still written").unwrap();
    // Work that never waited.
    save(&at("new"), "a plan of today that nobody has yet");
    save(&at("team"), "the team has this plan and its second part");
    mini.look().await;
    std::fs::write(at("going-2"), "nothing of the first is left").unwrap();
    mini.rounds().await;

    let sent = texts(&[
        ("plans/first.md", "first"),
        ("plans/new.md", "a plan of today that nobody has yet"),
        (
            "plans/team.md",
            "the team has this plan and its second part",
        ),
    ]);
    assert_eq!(there(&fake, &first), sent);
    for (name, text) in files_in(&folder) {
        let went = fake.any_body_holds(text.as_bytes());
        assert!(!went || sent.contains_key(&name), "{name}");
    }
    assert_eq!(mini.view(first.as_str())["counts"]["held_back"], 8);

    mini.share(first.as_str(), &workspace);
    mini.rounds().await;
    assert_eq!(there(&fake, &first), files_in(&folder));
}

/// Where the two edits of [`what_waits_waits_in_the_copy_that_rondun_makes`] are.
#[derive(Clone, Copy, Debug)]
enum Edited {
    /// In the project's folder, and in its copy beside the checkout.
    Folder,
    /// In the copies beside two checkouts.
    TwoCheckouts,
    /// In the project's folder, and in the copy that an agent was told before its repository got
    /// another project.
    OldPlace,
}

/// A file that waits for a person's yes is edited in two places before rondun compared them. It
/// keeps one text under the file's name and puts the other beside it, under a name of its own. Both
/// wait. So does the edit of a copy whose file is gone from the folder.
#[tokio::test]
async fn what_waits_waits_in_the_copy_that_rondun_makes() {
    for edited in [Edited::Folder, Edited::TwoCheckouts, Edited::OldPlace] {
        let fake = FakeServer::start().await;
        let (ana, workspace) = person(&fake).await;
        let first = on_another_machine(&fake, &ana, &workspace).await;
        let mut mini = Laptop::new(&fake, &ana);
        mini.rounds().await;
        let checkouts = ["app", "again"].map(|name| mini.repository(name, Some(APP)));
        let (repo, _) = mini.hook(&checkouts[0]);
        mini.rounds().await;
        mini.hook(&checkouts[1]);
        let folder = mini.folder(&repo);
        let leave = rules::project::ProjectHomeMove::Leave;
        mini.store
            .project_home(first.as_str(), leave, None)
            .unwrap();
        for path in ["plans/x.md", "plans/away.md"] {
            save(&folder.join(path), "waits");
        }
        mini.rounds().await;
        assert_eq!(mini.project(&repo), (first.to_string(), Home::Team));
        let beside = checkouts.map(|at| at.join(".rondun/files/app"));
        for place in &beside {
            assert_eq!(files_in(place)["plans/x.md"], "waits", "{edited:?}");
        }

        let places = match edited {
            Edited::TwoCheckouts => [&beside[0], &beside[1]],
            Edited::Folder | Edited::OldPlace => [&folder, &beside[0]],
        };
        let edits = [format!("one {edited:?}"), format!("two {edited:?}")];
        for (place, text) in places.iter().zip(&edits) {
            save(&place.join("plans/x.md"), text);
        }
        let away = format!("three {edited:?}");
        std::fs::remove_file(folder.join("plans/away.md")).unwrap();
        save(&beside[0].join("plans/away.md"), &away);
        if let Edited::OldPlace = edited {
            let second = fake.add_project(&workspace, "second");
            fake.set_repository_project(&repository_there(&fake, APP_KEY), &second);
        }
        mini.rounds().await;

        let mut here = files_in(&folder);
        assert_eq!(here.remove("plans/first.md").unwrap(), "first");
        assert_eq!(here.remove("plans/away.md").as_ref(), Some(&away));
        let kept: Vec<&String> = here.values().collect();
        assert_eq!(here.len(), 2, "{edited:?}: {here:?}");
        assert!(here.contains_key("plans/x.md"), "{here:?}");
        assert!(edits.iter().all(|text| kept.contains(&text)), "{here:?}");
        let sent = texts(&[("plans/first.md", "first")]);
        assert_eq!(there(&fake, &first), sent, "{edited:?}");
        for text in edits.iter().chain([&away]) {
            assert!(!fake.any_body_holds(text.as_bytes()), "{text}");
        }
        assert_eq!(mini.view(first.as_str())["counts"]["held_back"], 3);

        mini.share(first.as_str(), &workspace);
        mini.rounds().await;
        assert_eq!(there(&fake, &first), files_in(&folder), "{edited:?}");
    }
}

/// The other pair of the old version: only this machine's project, with nothing in it, and the
/// team's never came here. One folder before and after, and it is the team's.
#[tokio::test]
async fn an_empty_folder_of_this_machine_becomes_the_teams() {
    let fake = FakeServer::start().await;
    let (ana, workspace) = person(&fake).await;
    let mut mini = Laptop::new(&fake, &ana);
    let checkout = mini.repository("app", Some(APP));
    let (repo, _) = mini.hook(&checkout);
    mini.core.round(&mut Backoff::default()).await;
    let old = mini.left_by_the_old_version(&repo, "app");
    // Somebody gives the repository a project on the web.
    let project = fake.add_project(&workspace, "app");
    fake.save_project_file(&ana, &project, "plan.md", b"plan", 0);
    fake.set_repository_project(&repository_there(&fake, APP_KEY), &project);
    mini.rounds().await;
    assert_eq!(mini.project(&repo), (project.to_string(), Home::Team));
    assert!(mini.store.project(&old).is_err());
    assert_eq!(mini.project_folders(), ["app"]);
    assert_eq!(files_in(&mini.folder(&repo)), texts(&[("plan.md", "plan")]));
}

/// Files are in the folder that only this machine has. The repository goes to the team's project,
/// and the files stay, are sent to nobody, and are told. A person's yes moves them.
#[tokio::test]
async fn files_of_this_machine_stay_until_a_person_shares_them() {
    let fake = FakeServer::start().await;
    let (ana, workspace) = person(&fake).await;
    let project = on_another_machine(&fake, &ana, &workspace).await;
    let mut mini = Laptop::new(&fake, &ana);
    mini.rounds().await;
    let checkout = mini.repository("app", Some(APP));
    let second = mini.repository("app-two", Some(APP));
    let (repo, _) = mini.hook(&checkout);
    mini.hook(&second);
    mini.rounds().await;
    let old = mini.left_by_the_old_version(&repo, "app-2");
    let folder = mini.folders.projects().join("app-2");
    save(&folder.join("plans/mine.md"), "mine");
    save(&folder.join("personal/notes.md"), "notes");
    save(
        &second.join(".rondun/files/app-2/plans/beside.md"),
        "beside",
    );
    for _ in 0..2 {
        mini.rounds().await;
    }
    assert_eq!(mini.project(&repo), (project.to_string(), Home::Team));
    let (_, told) = mini.hook(&checkout);
    assert_eq!(told, Some(checkout.join(".rondun/files/app")));
    let mine = texts(&[
        ("personal/notes.md", "notes"),
        ("plans/beside.md", "beside"),
        ("plans/mine.md", "mine"),
    ]);
    assert_eq!(files_in(&folder), mine, "every file is still here");
    let first = texts(&[("plans/first.md", "first")]);
    assert_eq!(there(&fake, &project), first, "nothing was shared");
    assert!(!fake.any_body_holds(b"beside"));

    let view = mini.view(&old);
    assert_eq!(view["repository_now_in"]["id"], project.as_str());
    assert_eq!(view["share_to"]["id"], workspace.as_str());
    // An agent that was told the old place saves there again: it stays with the others.
    save(
        &checkout.join(".rondun/files/app-2/plans/again.md"),
        "again",
    );
    mini.rounds().await;
    assert_eq!(files_in(&folder)["plans/again.md"], "again");
    assert_eq!(there(&fake, &project), first);

    mini.share(&old, &workspace);
    for _ in 0..3 {
        mini.rounds().await;
    }
    let all = there(&fake, &project);
    let went = [
        "personal/notes.md",
        "plans/again.md",
        "plans/beside.md",
        "plans/mine.md",
    ];
    for path in went {
        assert!(all.contains_key(path), "{path}: {all:?}");
    }
    assert_eq!(all["plans/first.md"], "first");
    assert_eq!(mini.project_folders(), ["app"]);
    assert!(mini.store.project(&old).is_err());
    assert_eq!(folders_in(&checkout.join(".rondun/files")), ["app"]);
    assert_eq!(folders_in(&second.join(".rondun/files")), ["app"]);
}

/// Two repositories with the same name, one with a project on the server and one without: the
/// other one stays where it is, and nobody asks about it.
#[tokio::test]
async fn a_repository_of_the_same_name_is_let_be() {
    let fake = FakeServer::start().await;
    let (ana, workspace) = person(&fake).await;
    let project = on_another_machine(&fake, &ana, &workspace).await;
    let mut mini = Laptop::new(&fake, &ana);
    let ours = mini.repository("app", Some(APP));
    let other = mini.repository("other", Some("https://github.com/other/app.git"));
    let (ours_id, _) = mini.hook(&ours);
    let (other_id, _) = mini.hook(&other);
    mini.core.round(&mut Backoff::default()).await;
    let ours_old = mini.left_by_the_old_version(&ours_id, "app");
    let other_old = mini.left_by_the_old_version(&other_id, "app-2");
    save(&mini.folders.projects().join("app-2/a.md"), "other's");
    let before = fake.count("repository_project_set");
    mini.rounds().await;
    assert_eq!(mini.project(&ours_id), (project.to_string(), Home::Team));
    assert!(mini.store.project(&ours_old).is_err());
    assert_eq!(mini.project(&other_id), (other_old.clone(), Home::Machine));
    assert_eq!(mini.project_folders(), ["app", "app-2"]);
    let folder = mini.folders.projects().join("app-2");
    assert_eq!(files_in(&folder), texts(&[("a.md", "other's")]));
    assert_eq!(fake.count("repository_project_set"), before);
    assert!(mini.view(&other_old)["repository_now_in"].is_null());
    assert!(!fake.any_body_holds(b"other's"));
}

/// Two repositories the web put in one project: both are in it here.
#[tokio::test]
async fn two_repositories_of_one_project_share_its_folder() {
    let fake = FakeServer::start().await;
    let (ana, workspace) = person(&fake).await;
    let mut mini = Laptop::new(&fake, &ana);
    let mut ids = Vec::new();
    for name in ["app", "web"] {
        let at = mini.repository(name, Some(&format!("https://github.com/acme/{name}.git")));
        ids.push(mini.hook(&at).0);
    }
    mini.core.round(&mut Backoff::default()).await;
    for (id, name) in ids.iter().zip(["app", "web"]) {
        mini.left_by_the_old_version(id, name);
    }
    let project = fake.add_project(&workspace, "shop");
    for key in [APP_KEY, "github.com/acme/web"] {
        fake.set_repository_project(&repository_there(&fake, key), &project);
    }
    mini.rounds().await;
    for id in &ids {
        assert_eq!(mini.project(id), (project.to_string(), Home::Team));
    }
    assert_eq!(mini.project_folders(), ["shop"]);
}

/// A person put the repository into a project of this machine: that is their word, and they are
/// told where the team has it.
#[tokio::test]
async fn a_persons_project_stays_and_they_are_told() {
    let fake = FakeServer::start().await;
    let (ana, workspace) = person(&fake).await;
    let project = on_another_machine(&fake, &ana, &workspace).await;
    let mut mini = Laptop::new(&fake, &ana);
    let checkout = mini.repository("app", Some(APP));
    let (repo, _) = mini.hook(&checkout);
    let mine = new_id();
    let was = mini.store.project_of(&repo).unwrap().map(|p| p.id);
    mini.store
        .repository_into(&repo, &mine, Some("Mine"), &|_: &str| false, was.as_deref())
        .unwrap();
    mini.rounds().await;
    assert_eq!(mini.project(&repo), (mine.clone(), Home::Machine));
    assert_eq!(
        mini.view(&mine)["repository_now_in"]["id"],
        project.as_str()
    );
}

/// Signed out, a repository's project is this machine's from the start, and nobody has to be
/// asked: its folder is named at once, and no request is made.
#[tokio::test]
async fn signed_out_the_folder_is_named_at_once() {
    let fake = FakeServer::start().await;
    let (ana, _) = person(&fake).await;
    let mut mini = Laptop::new(&fake, &ana);
    mini.signed_in.store(false, Ordering::SeqCst);
    let checkout = mini.repository("app", Some(APP));
    let (repo, told) = mini.hook(&checkout);
    assert_eq!(told, Some(checkout.join(".rondun/files/app")));
    save(&told.unwrap().join("a.md"), "a");
    mini.rounds().await;
    assert_eq!(mini.project(&repo).1, Home::Machine);
    assert_eq!(files_in(&mini.folder(&repo)), texts(&[("a.md", "a")]));
    assert_eq!(fake.count("projects"), 0);
}

/// A repository of the team whose project is only here, with files, and none on the server: as
/// rondun 0.2.19 leaves it. Nothing changes and nothing is sent before a person shares it.
#[tokio::test]
async fn a_project_nobody_shared_stays_as_it_is() {
    let fake = FakeServer::start().await;
    let (ana, workspace) = person(&fake).await;
    let mut mini = Laptop::new(&fake, &ana);
    let checkout = mini.repository("app", Some(APP));
    let (repo, _) = mini.hook(&checkout);
    mini.core.round(&mut Backoff::default()).await;
    let old = mini.left_by_the_old_version(&repo, "app");
    save(&mini.folders.projects().join("app/a.md"), "a");
    mini.rounds().await;
    assert_eq!(mini.project(&repo), (old.clone(), Home::Machine));
    assert_eq!(fake.count("repository_project_set"), 0);
    assert!(!fake.any_body_holds(&sha256_hex(b"a").into_bytes()));
    let view = mini.view(&old);
    assert!(view["repository_now_in"].is_null());
    assert_eq!(view["share_to"]["id"], workspace.as_str());
}

/// The core stops in the middle of taking the empty folder away: its folder went and its row
/// stayed, or the copy beside the checkout went and the rest stayed.
#[tokio::test]
async fn an_empty_folder_that_went_half_way_goes_the_rest() {
    let fake = FakeServer::start().await;
    let (ana, workspace) = person(&fake).await;
    let project = on_another_machine(&fake, &ana, &workspace).await;
    for cut in 0..3 {
        let mut mini = Laptop::new(&fake, &ana);
        mini.rounds().await;
        let checkout = mini.repository("app", Some(APP));
        let (repo, _) = mini.hook(&checkout);
        mini.rounds().await;
        let old = mini.left_by_the_old_version(&repo, "app-2");
        let folder = mini.folders.projects().join("app-2");
        let beside = checkout.join(".rondun/files/app-2");
        std::fs::create_dir_all(&beside).unwrap();
        match cut {
            0 => std::fs::remove_dir(&beside).unwrap(),
            1 => std::fs::remove_file(folder.join(".rondun-project")).unwrap(),
            _ => std::fs::remove_dir_all(&folder).unwrap(),
        }
        mini.rounds().await;
        assert_eq!(mini.project(&repo), (project.to_string(), Home::Team));
        assert_eq!(mini.project_folders(), ["app"], "{cut}");
        assert_eq!(
            folders_in(&checkout.join(".rondun/files")),
            ["app"],
            "{cut}"
        );
        assert!(mini.store.project(&old).is_err(), "{cut}");
    }
}

/// The repository gets a remote after its first hooks: its agents keep the folder, with what is
/// in it, signed out and signed in.
#[tokio::test]
async fn a_repository_that_gets_an_address_keeps_its_folder() {
    let fake = FakeServer::start().await;
    let (ana, _) = person(&fake).await;
    for signed_in in [false, true] {
        let mut mini = Laptop::new(&fake, &ana);
        mini.signed_in.store(signed_in, Ordering::SeqCst);
        let checkout = mini.repository("app", None);
        let (before, _) = mini.hook(&checkout);
        mini.rounds().await;
        let (_, told) = mini.hook(&checkout);
        let told = told.unwrap();
        save(&told.join("plan.md"), "plan");
        mini.rounds().await;

        let address = format!("https://github.com/acme/app-{signed_in}.git");
        git(&checkout, &["remote", "add", "origin", &address]);
        let (after, _) = mini.hook(&checkout);
        assert_ne!(before, after, "two rows of the store");
        mini.rounds().await;
        mini.rounds().await;
        let (_, now) = mini.hook(&checkout);
        assert_eq!(now, Some(told.clone()), "signed in: {signed_in}");
        assert_eq!(files_in(&told), texts(&[("plan.md", "plan")]));
        assert_eq!(mini.project_folders(), ["app"], "signed in: {signed_in}");
        assert_eq!(mini.project(&before), mini.project(&after));
        if signed_in {
            mini.rounds().await;
            // The server knows two repositories, and has both in the one project.
            let key = format!("github.com/acme/app-{signed_in}");
            let there = fake.project_of(&repository_there(&fake, &key));
            assert_eq!(there.unwrap().as_str(), mini.project(&after).0);
        }
    }
}

/// Work stopped before the repository had an address, and went on after it got one: two rows of the
/// store, in one project. rondun asks about it, and the person links the two.
#[tokio::test]
async fn work_goes_on_in_a_repository_that_got_an_address() {
    let fake = FakeServer::start().await;
    let (ana, _) = person(&fake).await;
    let mut mini = Laptop::new(&fake, &ana);
    let checkout = mini.repository("app", None);
    let (before, _) = mini.hook(&checkout);
    mini.rounds().await;
    let folder = mini.folder(&before);
    save(&folder.join("plans/login.md"), "# Login\n\n- [ ] Form\n");
    mini.rounds().await;
    let claude = (Agent::ClaudeCode, "claude");
    let go = Some("Build plans/login.md");
    mini.does(&checkout, claude, 30, HookEvent::Prompt, go);
    let old = mini.does(&checkout, claude, 29, HookEvent::TurnFailed, None);

    git(&checkout, &["remote", "add", "origin", APP]);
    let (after, _) = mini.hook(&checkout);
    assert_ne!(before, after);
    mini.rounds().await;
    mini.rounds().await;
    mini.hook(&checkout);
    let codex = (Agent::Codex, "codex");
    let new = mini.does(&checkout, codex, 5, HookEvent::Prompt, Some("Go on"));
    assert_eq!((&old.repository_id, &new.repository_id), (&before, &after));
    let project = mini.project(&after).0;
    let now = system_now();
    mini.store
        .record_session_access(&new.id, &project, "plans/login.md", "write", "hook", now)
        .unwrap();
    let asked = mini.links().suggestions;
    let pairs: Vec<_> = asked.iter().map(|s| (&s.from, &s.to.session)).collect();
    let ids = (api::SessionId::new(&old.id), api::SessionId::new(&new.id));
    assert_eq!(pairs, [(&ids.0, &ids.1)]);

    mini.links_pair(&old, &new);
    let links = mini.links();
    assert!(links.suggestions.is_empty());
    assert!(links.links[0].current);
    let plan = mini.store.linked_plans(&new.id).unwrap().remove(0).file;
    assert_eq!(mini.store.file(&plan).unwrap().path, "plans/login.md");
}

/// The folder holds another repository of the same name now: cloned again, or made anew. They are
/// not one.
#[tokio::test]
async fn another_repository_in_the_same_folder_is_not_the_same() {
    let fake = FakeServer::start().await;
    let (ana, _) = person(&fake).await;
    let mut mini = Laptop::new(&fake, &ana);
    mini.signed_in.store(false, Ordering::SeqCst);
    let checkout = mini.repository("app", None);
    let (before, _) = mini.hook(&checkout);
    mini.rounds().await;
    save(&mini.folder(&before).join("plan.md"), "plan");
    std::fs::remove_dir_all(&checkout).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    mini.repository("app", Some(APP));
    let (after, _) = mini.hook(&checkout);
    mini.rounds().await;
    assert_ne!(mini.project(&before).0, mini.project(&after).0);
    assert!(files_in(&mini.folder(&after)).is_empty());
    let plan = texts(&[("plan.md", "plan")]);
    assert_eq!(files_in(&mini.folder(&before)), plan);
}

/// The repository that got an address is deleted, and another one is made in its folder, without an
/// address. rondun knows both by the folder alone. The second is another repository all the same:
/// its agents have a folder of their own, on this machine only, and nothing of it goes to the
/// first one's project, nor the other way.
#[tokio::test]
async fn a_repository_made_anew_in_the_folder_is_another_one() {
    let fake = FakeServer::start().await;
    let (ana, _) = person(&fake).await;
    let mut mini = Laptop::new(&fake, &ana);
    let checkout = mini.repository("app", None);
    let (before, _) = mini.hook(&checkout);
    mini.rounds().await;
    git(&checkout, &["remote", "add", "origin", APP]);
    let (first, _) = mini.hook(&checkout);
    mini.rounds().await;
    mini.hook(&checkout);
    mini.rounds().await;
    let (project, home) = mini.project(&first);
    assert_eq!(home, Home::Team);
    assert_eq!(mini.project(&before).0, project);
    save(&mini.folder(&first).join("plan.md"), "plan of a");
    mini.rounds().await;

    // The remote goes for a while: that is the same repository.
    git(&checkout, &["remote", "remove", "origin"]);
    let (same, told) = mini.hook(&checkout);
    assert_eq!(told, Some(checkout.join(".rondun/files/app")));
    assert_eq!(mini.project(&same).0, project);

    std::fs::remove_dir_all(&checkout).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    mini.repository("app", None);
    let (second, told) = mini.hook(&checkout);
    let told = told.unwrap();
    assert_eq!(mini.project(&second).1, Home::Machine);
    assert_ne!(mini.project(&second).0, project);
    let seen_in = mini.store.checkouts(&second, system_now()).unwrap();
    assert_eq!(seen_in, [checkout.to_string_lossy()]);
    assert_eq!(files_in(&told), BTreeMap::new());
    save(&told.join("notes.md"), "secret of b");
    mini.hook(&checkout);
    mini.rounds().await;
    assert!(!fake.any_body_holds(b"secret of b"));
    let notes = texts(&[("notes.md", "secret of b")]);
    assert_eq!(files_in(&mini.folder(&second)), notes);
    assert_eq!(folders_in(&checkout.join(".rondun/files")).len(), 1);
    assert_eq!(mini.project(&first), (project.clone(), Home::Team));

    // It gets an address of its own, and keeps its folder like any other.
    let other = "https://github.com/acme/other.git";
    git(&checkout, &["remote", "add", "origin", other]);
    let (now, _) = mini.hook(&checkout);
    mini.rounds().await;
    mini.hook(&checkout);
    mini.rounds().await;
    assert_eq!(mini.project(&now), mini.project(&second));
    assert_ne!(mini.project(&now).0, project);
    assert_eq!(mini.hook(&checkout).1, Some(told));
}

/// The same with rows of rondun 0.2.19, which noted nothing about the folder, in a team that
/// somebody else is in too. The core alone finds out, also when no hook ran since.
#[tokio::test]
async fn a_repository_made_anew_never_feeds_a_teams_project() {
    let fake = FakeServer::start().await;
    let (ana, _) = person(&fake).await;
    let bob = fake.add_person("bob");
    let team = fake.add_team(&ana);
    fake.add_member(&team, &bob, rules::people::Role::Member);
    let there_already = on_another_machine(&fake, &ana, &team).await;
    let shared = repository_there(&fake, APP_KEY);
    for hook_first in [true, false] {
        let mut mini = Laptop::new(&fake, &ana);
        mini.signed_in.store(false, Ordering::SeqCst);
        let checkout = mini.repository("app", None);
        let (before, _) = mini.hook(&checkout);
        mini.left_by_the_old_version(&before, "app");
        git(&checkout, &["remote", "add", "origin", APP]);
        let (after, _) = mini.hook(&checkout);
        mini.left_by_the_old_version(&after, "app-2");
        let db = rusqlite::Connection::open(mini.folders.data().join(store::FILE_NAME)).unwrap();
        let joined = "UPDATE repositories SET home = 'team', team_id = ?1, team_repository_id = ?2,
                        placing = 0 WHERE id = ?3";
        db.execute(joined, [team.as_str(), shared.as_str(), &after])
            .unwrap();
        db.execute("UPDATE repositories SET placing = 0", [])
            .unwrap();
        mini.signed_in.store(true, Ordering::SeqCst);
        mini.rounds().await;
        mini.rounds().await;
        assert_eq!(mini.project(&after).0, there_already.as_str());
        assert_eq!(mini.project(&before).0, there_already.as_str());

        std::fs::remove_dir_all(&checkout).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        mini.repository("app", None);
        if !hook_first {
            mini.rounds().await;
            assert_ne!(
                mini.store.project_of(&before).unwrap().map(|p| p.id),
                Some(there_already.to_string())
            );
        }
        let (second, told) = mini.hook(&checkout);
        assert_eq!(second, before, "the store knows it by its folder");
        let text = format!("salaries {hook_first}");
        save(&told.unwrap().join("salaries.md"), &text);
        mini.hook(&checkout);
        mini.rounds().await;
        assert!(!fake.any_body_holds(text.as_bytes()), "sent to the team");
        assert!(!there(&fake, &there_already).contains_key("salaries.md"));
        assert_eq!(mini.project(&second).1, Home::Machine);
        assert_eq!(mini.project(&after).0, there_already.as_str());
    }
}

/// A repository with an address is moved into the folder of one that had none, and is the older of
/// the two. From before rondun noted anything about the folder's git data, the age alone doesn't
/// tell them apart, but the address was there while rondun still saw a repository without one.
#[tokio::test]
async fn a_repository_moved_into_the_folder_is_not_the_one_that_was_there() {
    let fake = FakeServer::start().await;
    let (ana, _) = person(&fake).await;
    for changed_since in [false, true] {
        let mut mini = Laptop::new(&fake, &ana);
        mini.signed_in.store(false, Ordering::SeqCst);
        let moved = mini.repository("elsewhere", Some(APP));
        let hour = Duration::from_secs(3600);
        for name in ["description", "config"] {
            let at = moved.join(".git").join(name);
            std::fs::write(&at, std::fs::read(&at).unwrap_or_default()).unwrap();
            let file = std::fs::File::options().write(true).open(&at).unwrap();
            file.set_modified(SystemTime::now() - hour).unwrap();
        }
        if changed_since {
            // Git wrote its settings since then, and kept when it first heard of a branch there.
            let since = (system_now().0 - 3_600_000) / 1000;
            let zero = "0".repeat(40);
            let one = "1".repeat(40);
            let line = format!("{zero} {one} T <t@example.invalid> {since} +0000\tfetch\n");
            save(&moved.join(".git/logs/refs/remotes/origin/main"), &line);
        }
        let checkout = mini.repository("app", None);
        let (before, _) = mini.hook(&checkout);
        mini.left_by_the_old_version(&before, "app");
        save(&mini.folders.projects().join("app/plan.md"), "plan");

        std::fs::remove_dir_all(&checkout).unwrap();
        std::fs::rename(&moved, &checkout).unwrap();
        if changed_since {
            git(&checkout, &["config", "user.name", "T"]);
        }
        let (after, _) = mini.hook(&checkout);
        mini.rounds().await;
        assert_ne!(
            mini.project(&before).0,
            mini.project(&after).0,
            "changed since: {changed_since}"
        );
        assert!(files_in(&mini.folder(&after)).is_empty());
        assert_eq!(
            files_in(&mini.folder(&before)),
            texts(&[("plan.md", "plan")])
        );
    }
}

/// Two projects of one repository, made before rondun knew that it is one: the empty one goes.
#[tokio::test]
async fn two_folders_of_a_repository_with_a_new_address_become_one() {
    let fake = FakeServer::start().await;
    let (ana, _) = person(&fake).await;
    for files_in_the_old in [false, true] {
        let mut mini = Laptop::new(&fake, &ana);
        mini.signed_in.store(false, Ordering::SeqCst);
        let checkout = mini.repository("app", None);
        let (before, _) = mini.hook(&checkout);
        // The old version left each its own folder.
        let old = mini.left_by_the_old_version(&before, "app");
        git(&checkout, &["remote", "add", "origin", APP]);
        let (after, _) = mini.hook(&checkout);
        mini.left_by_the_old_version(&after, "app-2");
        if files_in_the_old {
            save(&mini.folders.projects().join("app/plan.md"), "plan");
        }
        mini.rounds().await;
        assert_eq!(mini.project(&after).0, old);
        assert_eq!(mini.project(&before).0, old);
        assert_eq!(mini.project_folders(), ["app"]);
        assert_eq!(
            files_in(&mini.folder(&after)).len(),
            usize::from(files_in_the_old)
        );
    }
}
