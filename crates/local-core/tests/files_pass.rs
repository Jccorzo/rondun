//! One pass over a project folder against the test team server (plan 07, 5 and 11.3): what the
//! scan finds is sent, what a teammate saves is fetched, and the guards hold.

use api::project::{ProjectChanges, Projects};
use api::requests::One;
use api::{MachineId, ProjectId, TeamId};
use local_core::files::blobs::sha256_hex;
use local_core::files::{PassOptions, PassReport, folder_of, pass};
use local_core::net::{NetConfig, Reply, Server, http_client};
use rules::project::FolderState;
use rules::project_file::{FileState, FileSync, HeldBack};
use rules::repository::Home;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};
use store::Store;
use testkit::server::{FakeServer, TestPerson, new_id};

/// A temporary folder, removed at the end.
struct Temp(PathBuf);

impl Temp {
    fn new() -> Temp {
        let p = std::env::temp_dir().join(format!("as-files-pass-{}", new_id()));
        std::fs::create_dir_all(&p).unwrap();
        Temp(p)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// One machine of a person: its own folders and store, signed in to the test server.
struct Machine {
    _home: Temp,
    folders: platform::Folders,
    store: Store,
    server: Server,
    project: String,
}

fn folders(root: &Path) -> platform::Folders {
    let vars = platform::Vars {
        rondun_home: Some(root.to_path_buf()),
        user_id: Some("test".into()),
        ..platform::Vars::default()
    };
    platform::Folders::resolve(platform::Os::current(), &vars).unwrap()
}

fn open_store(folders: &platform::Folders) -> Store {
    std::fs::create_dir_all(folders.data()).unwrap();
    Store::open(&folders.data().join(store::FILE_NAME)).unwrap()
}

impl Machine {
    /// A machine of `person` that keeps `project` of `team`, as the server lists it.
    async fn of(
        fake: &FakeServer,
        person: &TestPerson,
        team: &TeamId,
        project: &ProjectId,
    ) -> Machine {
        let home = Temp::new();
        let folders = folders(&home.0);
        let mut store = open_store(&folders);
        let token = fake.add_machine(person, &MachineId::new(new_id()), "anas-mac");
        let server = Server::new(
            http_client(&NetConfig::default()).unwrap(),
            &fake.url,
            Some(token),
        );
        let Reply::Done { answer, .. } = server
            .route::<(), One<Projects>>("projects", &[team.as_str()], None, None)
            .await
        else {
            panic!("the team's projects are listed");
        };
        let view = answer
            .view
            .projects
            .into_iter()
            .find(|p| p.id == *project)
            .expect("the project is listed");
        let p = store.seen_project(&view, &|_: &str| false).unwrap();
        Machine {
            _home: home,
            folders,
            store,
            server,
            project: p.id,
        }
    }

    fn folder(&mut self) -> PathBuf {
        let p = self.store.project(&self.project).unwrap();
        folder_of(&self.folders, &p)
    }

    /// Writes a file as an editor would, dated a little in the past, so the scan takes it at
    /// once (a file changed in the last 2 seconds waits).
    fn put(&mut self, path: &str, bytes: &[u8]) {
        let at = self.folder().join(path);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(&at, bytes).unwrap();
        settle(&at);
    }

    fn read(&mut self, path: &str) -> Option<Vec<u8>> {
        std::fs::read(self.folder().join(path)).ok()
    }

    fn remove(&mut self, path: &str) {
        std::fs::remove_file(self.folder().join(path)).unwrap();
    }

    async fn pass(&mut self) -> PassReport {
        self.pass_with(&options()).await
    }

    async fn pass_with(&mut self, o: &PassOptions) -> PassReport {
        let project = self.project.clone();
        pass(
            &mut self.store,
            &self.folders,
            &project,
            Some(&self.server),
            o,
        )
        .await
    }

    /// A pass over another project of this machine.
    async fn pass_of(&mut self, project: &str) -> PassReport {
        pass(
            &mut self.store,
            &self.folders,
            project,
            Some(&self.server),
            &options(),
        )
        .await
    }

    fn row(&mut self, path: &str) -> store::FileRow {
        self.store
            .file_at(&self.project, path)
            .unwrap()
            .unwrap_or_else(|| panic!("a row for {path}"))
    }
}

/// Dates a file 10 seconds back.
fn settle(at: &Path) {
    dated(at, Duration::from_secs(10));
}

/// Dates a file that long ago.
fn dated(at: &Path, ago: Duration) {
    let f = std::fs::File::options().write(true).open(at).unwrap();
    f.set_modified(SystemTime::now() - ago).unwrap();
}

fn options() -> PassOptions {
    PassOptions::core(Duration::from_secs(30))
}

fn sandbox() -> PassOptions {
    PassOptions {
        record_deletes: false,
        sandbox: true,
        ..options()
    }
}

/// A team with one project and its owner.
async fn team(fake: &FakeServer) -> (TestPerson, TeamId, ProjectId) {
    let ana = fake.add_person("ana");
    let team = fake.add_team(&ana);
    let project = fake.add_project(&team, "shop");
    (ana, team, project)
}

fn on_server(
    fake: &FakeServer,
    project: &ProjectId,
    path: &str,
) -> Option<testkit::server::ServerFile> {
    fake.project_files(project)
        .into_iter()
        .find(|f| f.path == path)
}

#[tokio::test]
async fn a_new_file_in_the_folder_is_found_and_sent() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass().await;
    assert!(
        m.folder().join(".rondun-project").is_file(),
        "the folder is made"
    );
    m.put("plans/rollout.md", b"step 1");
    let r = m.pass().await;
    assert_eq!(r.stopped, None);
    assert_eq!((r.changed, r.sent), (1, 1), "{r:?}");
    let f = on_server(&fake, &project, "plans/rollout.md").expect("sent");
    assert_eq!(f.content.as_deref(), Some(&b"step 1"[..]));
    assert_eq!(m.row("plans/rollout.md").sync, FileSync::Synced);
    // Nothing new: nothing sent.
    let again = m.pass().await;
    assert_eq!((again.changed, again.sent), (0, 0), "{again:?}");
}

#[tokio::test]
async fn a_file_still_being_written_waits_for_the_next_scan() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass().await;
    let at = m.folder().join("draft.md");
    std::fs::write(&at, b"half").unwrap();
    let r = m.pass().await;
    assert_eq!(r.sent, 0);
    assert!(on_server(&fake, &project, "draft.md").is_none());
    settle(&at);
    let r = m.pass().await;
    assert_eq!(r.sent, 1, "{r:?}");
}

#[tokio::test]
async fn an_edit_made_while_the_core_was_down_is_found_at_start() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.put("a.md", b"one");
    m.put("b.md", b"bee");
    m.pass().await;
    // The core stops; the person edits, adds and removes; the core starts again.
    let path = m.folders.data().join(store::FILE_NAME);
    m.put("a.md", b"two");
    m.put("c.md", b"sea");
    m.remove("b.md");
    m.store = Store::open(&path).unwrap();
    let r = m.pass().await;
    assert_eq!(r.sent, 3, "{r:?}");
    assert_eq!(
        on_server(&fake, &project, "a.md")
            .unwrap()
            .content
            .as_deref(),
        Some(&b"two"[..])
    );
    assert!(on_server(&fake, &project, "c.md").is_some());
    assert_eq!(
        on_server(&fake, &project, "b.md").unwrap().state,
        rules::project_file::FileState::Deleted
    );
}

#[tokio::test]
async fn a_removed_file_is_sent_as_a_delete_and_a_sandbox_pass_never_does() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.put("a.md", b"one");
    m.put("b.md", b"two");
    m.pass().await;
    // In a sandbox a missing file is put back, never deleted.
    m.remove("a.md");
    let r = m.pass_with(&sandbox()).await;
    assert_eq!(r.sent, 0, "{r:?}");
    assert_eq!(m.read("a.md").as_deref(), Some(&b"one"[..]));
    assert_eq!(
        on_server(&fake, &project, "a.md").unwrap().state,
        rules::project_file::FileState::Live
    );
    // On a laptop it is a delete.
    m.remove("a.md");
    let r = m.pass().await;
    assert_eq!(r.sent, 1, "{r:?}");
    assert_eq!(
        on_server(&fake, &project, "a.md").unwrap().state,
        rules::project_file::FileState::Deleted
    );
}

#[tokio::test]
async fn a_missing_folder_sends_no_deletes() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.put("a.md", b"one");
    m.pass().await;
    let folder = m.folder();
    std::fs::remove_dir_all(&folder).unwrap();
    let r = m.pass().await;
    assert_eq!(r.sent, 0);
    assert!(r.stopped.is_some());
    let p = m.store.project(&m.project).unwrap();
    assert_eq!(p.folder_state, FolderState::Missing);
    assert_eq!(
        on_server(&fake, &project, "a.md").unwrap().state,
        rules::project_file::FileState::Live
    );
    // The disk comes back: syncing goes on by itself.
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join(".rondun-project"), marker_of(&m)).unwrap();
    std::fs::write(folder.join("a.md"), b"one").unwrap();
    let r = m.pass().await;
    assert_eq!(r.stopped, None, "{r:?}");
    let p = m.store.project(&m.project).unwrap();
    assert_eq!(p.folder_state, FolderState::Ok);
}

fn marker_of(m: &Machine) -> String {
    serde_json::json!({"project": m.project, "name": "shop"}).to_string()
}

#[tokio::test]
async fn most_files_gone_sends_no_deletes_until_a_person_says_so() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    for n in 0..12 {
        m.put(&format!("docs/{n}.md"), format!("doc {n}").as_bytes());
    }
    m.pass().await;
    std::fs::remove_dir_all(m.folder().join("docs")).unwrap();
    let r = m.pass().await;
    assert_eq!(r.sent, 0, "{r:?}");
    assert_eq!(
        m.store.project(&m.project).unwrap().folder_state,
        FolderState::ManyMissing
    );
    assert!(
        fake.project_files(&project)
            .iter()
            .all(|f| f.state == rules::project_file::FileState::Live)
    );
    // The person says they are deleted: the deletes go.
    local_core::files::views::folder_decision(
        &mut m.store,
        &m.folders,
        &m.project.clone(),
        &api::project::FolderDecision {
            decision: api::Word(rules::project::FolderChoice::DeleteThem),
            seen: api::Word(FolderState::ManyMissing),
        },
        rules::actions::Surface::App,
        rules::Millis(1),
    )
    .unwrap();
    let r = m.pass().await;
    assert_eq!(r.sent, 12, "{r:?}");
}

#[tokio::test]
async fn put_back_writes_every_file_again() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    for n in 0..12 {
        m.put(&format!("docs/{n}.md"), format!("doc {n}").as_bytes());
    }
    m.pass().await;
    let folder = m.folder();
    std::fs::remove_dir_all(&folder).unwrap();
    m.pass().await;
    assert_eq!(
        m.store.project(&m.project).unwrap().folder_state,
        FolderState::Missing
    );
    // An old decision is refused: the person saw another state.
    let stale = local_core::files::views::folder_decision(
        &mut m.store,
        &m.folders,
        &m.project.clone(),
        &api::project::FolderDecision {
            decision: api::Word(rules::project::FolderChoice::PutBack),
            seen: api::Word(FolderState::ManyMissing),
        },
        rules::actions::Surface::App,
        rules::Millis(1),
    );
    assert!(matches!(&stale, Err(e) if e.refusal().code == rules::Code::Stale));
    local_core::files::views::folder_decision(
        &mut m.store,
        &m.folders,
        &m.project.clone(),
        &api::project::FolderDecision {
            decision: api::Word(rules::project::FolderChoice::PutBack),
            seen: api::Word(FolderState::Missing),
        },
        rules::actions::Surface::App,
        rules::Millis(1),
    )
    .unwrap();
    for n in 0..12 {
        assert_eq!(
            m.read(&format!("docs/{n}.md")),
            Some(format!("doc {n}").into_bytes())
        );
    }
    let r = m.pass().await;
    assert_eq!((r.sent, r.stopped.clone()), (0, None), "{r:?}");
}

#[tokio::test]
async fn a_renamed_folder_is_deletes_and_creates_and_does_not_trip_the_guard() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    for n in 0..12 {
        m.put(&format!("docs/{n}.md"), format!("doc {n}").as_bytes());
    }
    m.pass().await;
    let folder = m.folder();
    std::fs::rename(folder.join("docs"), folder.join("notes")).unwrap();
    let r = m.pass().await;
    assert_eq!(r.stopped, None, "{r:?}");
    assert_eq!(r.sent, 24, "{r:?}");
    assert_eq!(
        m.store.project(&m.project).unwrap().folder_state,
        FolderState::Ok
    );
}

#[tokio::test]
async fn ignored_names_are_never_tracked() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.put(".DS_Store", b"x");
    m.put("notes.md.swp", b"x");
    m.put("node_modules/a/index.js", b"x");
    m.put("notes.md", b"kept");
    m.pass().await;
    let paths: Vec<String> = m
        .store
        .files(&m.project)
        .unwrap()
        .into_iter()
        .map(|f| f.path)
        .collect();
    assert_eq!(paths, ["notes.md"]);
}

#[tokio::test]
async fn a_file_over_one_mebibyte_is_held_back_and_never_replaced() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    let big = vec![b'a'; rules::project_file::MAX_FILE_BYTES + 1];
    m.put("big.txt", &big);
    let r = m.pass().await;
    assert_eq!(r.sent, 0);
    let row = m.row("big.txt");
    assert_eq!(row.held, Some(HeldBack::TooLarge));
    assert!(on_server(&fake, &project, "big.txt").is_none());
    assert_eq!(m.read("big.txt"), Some(big));
}

#[tokio::test]
async fn a_file_with_a_secret_is_held_back_and_its_bytes_are_never_sent() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    let secret = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
    m.put("notes.md", format!("token = {secret}\n").as_bytes());
    m.put(".env", b"PASSWORD=hunter2\n");
    let r = m.pass().await;
    assert_eq!(r.sent, 0, "{r:?}");
    assert_eq!(m.row("notes.md").held, Some(HeldBack::Secret));
    assert_eq!(m.row(".env").held, Some(HeldBack::SecretFile));
    assert!(!fake.any_body_holds(secret.as_bytes()));
    assert!(!fake.any_body_holds(b"hunter2"));
    // Taken out, the file goes.
    m.put("notes.md", b"token = (in the keychain)\n");
    let r = m.pass().await;
    assert_eq!(r.sent, 1, "{r:?}");
}

#[tokio::test]
async fn a_teammates_save_is_fetched_into_the_folder() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass().await;
    let bob = fake.add_person("bob");
    fake.add_member(&team, &bob, rules::people::Role::Member);
    let (status, _) = fake.save_project_file(&bob, &project, "plans/next.md", b"bob's plan", 0);
    assert_eq!(status, 200);
    let r = m.pass().await;
    assert_eq!(r.fetched, 1, "{r:?}");
    assert_eq!(m.read("plans/next.md").as_deref(), Some(&b"bob's plan"[..]));
    assert_eq!(m.row("plans/next.md").sync, FileSync::Synced);
    // Bob deletes it: it goes from the folder, and so does the empty folder.
    let id = on_server(&fake, &project, "plans/next.md").unwrap().id;
    fake.delete_project_file(&bob, &id);
    let r = m.pass().await;
    assert_eq!(r.fetched, 1, "{r:?}");
    assert_eq!(m.read("plans/next.md"), None);
    assert!(!m.folder().join("plans").exists());
}

/// The server's path becomes a file name here. One the rules refuse (out of the folder, into
/// `.git`) is never written, and the rest of the project is still fetched.
#[tokio::test]
async fn a_file_the_server_names_with_a_refused_path_is_never_written() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass().await;
    let bob = fake.add_person("bob");
    fake.add_member(&team, &bob, rules::people::Role::Member);
    for (name, bad) in [
        ("one.md", "../outside.md"),
        ("two.md", ".git/config"),
        ("three.md", "notes/../../up.md"),
    ] {
        let (status, _) = fake.save_project_file(&bob, &project, name, b"planted", 0);
        assert_eq!(status, 200);
        let id = on_server(&fake, &project, name).unwrap().id;
        fake.set_project_file_path(&id, bad);
    }
    let (status, _) = fake.save_project_file(&bob, &project, "plans/next.md", b"bob's plan", 0);
    assert_eq!(status, 200);
    let r = m.pass().await;
    assert_eq!(r.fetched, 1, "{r:?}");
    assert_eq!(r.failed, None, "{r:?}");
    assert_eq!(m.read("plans/next.md").as_deref(), Some(&b"bob's plan"[..]));
    let folder = m.folder();
    assert!(!folder.join(".git").exists());
    assert!(!folder.parent().unwrap().join("outside.md").exists());
    assert!(!folder.parent().unwrap().join("up.md").exists());
    // The next pass has nothing left to do for them.
    let r = m.pass().await;
    assert_eq!((r.fetched, r.left), (0, 0), "{r:?}");
}

#[tokio::test]
async fn a_fetch_never_replaces_a_file_edited_since_the_scan() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.put("a.md", b"one");
    m.pass().await;
    let bob = fake.add_person("bob");
    fake.add_member(&team, &bob, rules::people::Role::Member);
    fake.save_project_file(&bob, &project, "a.md", b"bob's", 1);
    // Ana edits after the scan of the next pass would run: simulated by editing with a fresh
    // time, which the scan leaves for the next pass (still being written).
    let at = m.folder().join("a.md");
    std::fs::write(&at, b"ana's").unwrap();
    m.pass().await;
    assert_eq!(m.read("a.md").as_deref(), Some(&b"ana's"[..]));
    // Once still, it is sent on its old base and the server keeps both.
    settle(&at);
    let r = m.pass().await;
    assert_eq!(r.conflicts, 1, "{r:?}");
    assert_eq!(m.read("a.md").as_deref(), Some(&b"bob's"[..]));
    let copy = fake
        .project_files(&project)
        .into_iter()
        .find(|f| f.conflict_of.is_some())
        .expect("a conflict copy");
    assert_eq!(m.read(&copy.path).as_deref(), Some(&b"ana's"[..]));
}

/// Somebody who saves files of a folder while a pass changes them, on a thread of its own.
struct Saver {
    stop: Arc<AtomicBool>,
    thread: std::thread::JoinHandle<Vec<String>>,
}

impl Saver {
    /// Saves each of `names` in `folder` once, as an editor does: a new file takes the place of the
    /// old one. `now` says, of the names in the folder, when it is time for the file at an index.
    fn start(
        folder: PathBuf,
        names: Vec<String>,
        now: impl Fn(&[String], usize) -> bool + Send + 'static,
    ) -> Saver {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let thread = std::thread::spawn(move || {
            let mut saved = vec![false; names.len()];
            while !stopped.load(Ordering::Relaxed) {
                let there: Vec<String> = std::fs::read_dir(&folder)
                    .unwrap()
                    .flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect();
                for (i, name) in names.iter().enumerate() {
                    if !saved[i] && now(&there, i) {
                        let new = folder.join(format!("{name}.new"));
                        std::fs::write(&new, format!("ana's {name}")).unwrap();
                        saved[i] = std::fs::rename(&new, folder.join(name)).is_ok();
                    }
                }
            }
            let saved = saved.into_iter().zip(names);
            saved
                .filter_map(|(yes, name)| yes.then_some(name))
                .collect()
        });
        Saver { stop, thread }
    }

    /// The files it saved.
    fn end(self) -> Vec<String> {
        self.stop.store(true, Ordering::Relaxed);
        self.thread.join().unwrap()
    }
}

/// Whether rondun's new file for `name` lies beside it: the moment before it takes its place.
fn new_one_beside(there: &[String], name: &str) -> bool {
    let start = format!(".{name}.");
    there
        .iter()
        .any(|n| n.starts_with(&start) && n.ends_with(".tmp"))
}

/// What Ana saved is in the folder, and once it is still it reaches the team, beside bob's.
async fn all_is_kept(fake: &FakeServer, project: &ProjectId, m: &mut Machine, saved: &[String]) {
    let lost: Vec<&String> = saved
        .iter()
        .filter(|name| m.read(name) != Some(format!("ana's {name}").into_bytes()))
        .collect();
    assert!(lost.is_empty(), "lost of {}: {lost:?}", saved.len());
    for name in saved {
        settle(&m.folder().join(name));
    }
    m.pass().await;
    let there = fake.project_files(project);
    for name in saved {
        let text = format!("ana's {name}").into_bytes();
        assert!(
            there.iter().any(|f| f.content.as_ref() == Some(&text)),
            "{name}"
        );
    }
}

/// A person saves a file of the project's folder right when the pass puts the team's version in its
/// place. Theirs stays, and the next pass sends it.
#[tokio::test]
#[cfg_attr(
    windows,
    ignore = "a disk there doesn't swap two files: PF57 in open-questions.md"
)]
async fn a_save_while_the_teams_version_arrives_is_kept() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    let names: Vec<String> = (10..30).map(|n| format!("a{n}.md")).collect();
    for name in &names {
        m.put(name, b"one");
    }
    m.pass().await;
    let bob = fake.add_person("bob");
    fake.add_member(&team, &bob, rules::people::Role::Member);
    for name in &names {
        fake.save_project_file(&bob, &project, name, b"bob's", 1);
    }
    let of = names.clone();
    let saver = Saver::start(m.folder(), names, move |there, i| {
        new_one_beside(there, &of[i])
    });
    m.pass().await;
    let saved = saver.end();
    all_is_kept(&fake, &project, &mut m, &saved).await;
}

/// The same right after the team's version took its place, before the pass noted its size and date.
/// The next pass that only looks at those sends what the person saved.
#[tokio::test]
async fn a_save_right_after_the_teams_version_arrived_is_sent_at_once() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    let names: Vec<String> = (10..40).map(|n| format!("a{n}.md")).collect();
    for name in &names {
        m.put(name, b"one");
    }
    m.pass().await;
    let bob = fake.add_person("bob");
    fake.add_member(&team, &bob, rules::people::Role::Member);
    for name in &names {
        fake.save_project_file(&bob, &project, name, b"bob's", 1);
    }
    let (of, folder) = (names.clone(), m.folder());
    let saver = Saver::start(m.folder(), names, move |_, i| {
        std::fs::read(folder.join(&of[i])).is_ok_and(|text| text == b"bob's")
    });
    m.pass().await;
    let saved = saver.end();
    assert!(!saved.is_empty());
    // Their dates stay as they are: only their age lets the next pass take them.
    tokio::time::sleep(Duration::from_millis(2100)).await;
    m.pass().await;
    let there = fake.project_files(&project);
    let sent = |name: &&String| {
        let text = format!("ana's {name}").into_bytes();
        there.iter().any(|f| f.content.as_ref() == Some(&text))
    };
    let (sent, waits): (Vec<_>, Vec<_>) = saved.iter().partition(sent);
    assert!(waits.is_empty(), "{waits:?} wait, {} are sent", sent.len());
}

/// The same right after rondun wrote a file for the app, with a text of the same length. Not on Windows:
/// there two saves within some milliseconds can have the same date, and a text of the same length is
/// then found by the hourly scan that reads every file (docs/open-questions.md, PF57).
#[tokio::test]
async fn a_save_right_after_rondun_wrote_the_file_is_sent_at_once() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.put("first.md", b"one");
    m.pass().await;
    let names: Vec<String> = (10..40).map(|n| format!("a{n}.md")).collect();
    let (of, folder) = (names.clone(), m.folder());
    let saver = Saver::start(m.folder(), names.clone(), move |_, i| {
        std::fs::read(folder.join(&of[i])).is_ok_and(|text| text.starts_with(b"rondun "))
    });
    for name in &names {
        let longer = if std::env::consts::OS == "windows" {
            "."
        } else {
            ""
        };
        let text = format!("rondun {}{longer}", &name[1..]);
        assert_eq!(
            text.len(),
            format!("ana's {name}").len() + longer.len(),
            "only the date tells them apart, but for Windows"
        );
        // An error: she saved it before it was noted at all, and the app is told so.
        let _ = local_core::files::local::write_text(
            &mut m.store,
            &m.folders,
            &m.project,
            name,
            &text,
            None,
            rules::project_file::VersionSource::Folder,
            None,
            rules::Millis(1_800_000_000_000),
        );
    }
    let saved = saver.end();
    assert!(!saved.is_empty());
    tokio::time::sleep(Duration::from_millis(2100)).await;
    m.pass().await;
    let there = fake.project_files(&project);
    let waits = saved.iter().filter(|name| {
        let text = format!("ana's {name}").into_bytes();
        !there.iter().any(|f| f.content.as_ref() == Some(&text))
    });
    let waits: Vec<_> = waits.collect();
    assert!(waits.is_empty(), "{waits:?} wait, of {}", saved.len());
}

/// While another program of rondun replaces an old file, that file has a temporary name for a moment,
/// with its old date. A pass takes nothing of such a name away then: the other one would tell that
/// its write failed. What a program that ended half way left goes with the next pass.
#[tokio::test]
async fn a_pass_leaves_the_file_that_another_program_replaces_right_now() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.put("plans/b.md", b"the new text");
    m.pass().await;
    let beside =
        [".b.md.4242-7.tmp", ".b.md.rondun.part"].map(|n| m.folder().join("plans").join(n));
    for at in &beside {
        std::fs::write(at, b"the old text").unwrap();
        dated(at, Duration::from_secs(2 * 60 * 60));
    }
    let lock = m.folders.locks().join(format!("files-{}.lock", m.project));
    let lock = platform::FileLock::acquire(&lock, Duration::from_secs(1)).unwrap();
    let files = beside.clone();
    let other = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(400));
        let there = files.iter().all(|at| at.exists());
        drop(lock);
        there
    });
    m.pass().await;
    assert!(other.join().unwrap(), "taken away under the other's hands");
    m.pass().await;
    assert!(beside.iter().all(|at| !at.exists()));
    assert_eq!(m.read("plans/b.md").as_deref(), Some(&b"the new text"[..]));
}

/// The same while the pass puts the team's version over a file whose own send came too late.
#[tokio::test]
#[cfg_attr(
    windows,
    ignore = "a disk there doesn't swap two files: PF57 in open-questions.md"
)]
async fn a_save_while_a_conflict_is_put_in_place_is_kept() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    let names: Vec<String> = (10..30).map(|n| format!("a{n}.md")).collect();
    for name in &names {
        m.put(name, b"one");
    }
    m.pass().await;
    let bob = fake.add_person("bob");
    fake.add_member(&team, &bob, rules::people::Role::Member);
    for name in &names {
        fake.save_project_file(&bob, &project, name, b"bob's", 1);
        m.put(name, b"ana's first");
    }
    let of = names.clone();
    let saver = Saver::start(m.folder(), names, move |there, i| {
        new_one_beside(there, &of[i])
    });
    m.pass().await;
    let saved = saver.end();
    all_is_kept(&fake, &project, &mut m, &saved).await;
}

/// The same while the pass removes what the team deleted. The files are large, so that there is time
/// between the look at one and its removal. Ana saves every second one, some time after the one
/// before it went.
#[tokio::test]
#[cfg_attr(
    windows,
    ignore = "a disk there doesn't swap two files: PF57 in open-questions.md"
)]
async fn a_save_while_a_file_the_team_deleted_goes_is_kept() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    let names: Vec<String> = (10..50).map(|n| format!("a{n}.md")).collect();
    for name in &names {
        let line = format!("{name}\n");
        let text = line.repeat(rules::project_file::MAX_FILE_BYTES / line.len());
        m.put(name, text.as_bytes());
    }
    while m.pass().await.sent > 0 {}
    let bob = fake.add_person("bob");
    fake.add_member(&team, &bob, rules::people::Role::Member);
    for f in fake.project_files(&project) {
        fake.delete_project_file(&bob, &f.id);
    }
    let of = names.clone();
    let saver = Saver::start(m.folder(), names, move |there, i| {
        let time = i % 2 == 1 && !there.contains(&of[i - 1]);
        if time {
            std::thread::sleep(Duration::from_micros(100 * i as u64));
        }
        time
    });
    m.pass().await;
    let saved = saver.end();
    all_is_kept(&fake, &project, &mut m, &saved).await;
}

#[tokio::test]
async fn a_stale_send_puts_both_files_in_the_folder() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.put("a.md", b"one");
    m.pass().await;
    let bob = fake.add_person("bob");
    fake.add_member(&team, &bob, rules::people::Role::Member);
    fake.save_project_file(&bob, &project, "a.md", b"bob's", 1);
    m.put("a.md", b"ana's");
    let r = m.pass().await;
    assert_eq!(r.conflicts, 1, "{r:?}");
    assert_eq!(m.read("a.md").as_deref(), Some(&b"bob's"[..]));
    let copy = m
        .store
        .files(&m.project)
        .unwrap()
        .into_iter()
        .find(|f| f.conflict_of.is_some())
        .expect("the copy has a row");
    assert_eq!(m.read(&copy.path).as_deref(), Some(&b"ana's"[..]));
    assert_eq!(m.row("a.md").sync, FileSync::Synced);
    assert_eq!(copy.sync, FileSync::Synced);
    // Nothing more to do.
    let r = m.pass().await;
    assert_eq!((r.sent, r.conflicts, r.fetched), (0, 0, 0), "{r:?}");
}

/// Two machines write a file with the same path before either has the other's. The team has one file
/// there, and both have it from then on: what one saves reaches the other, with no more copies.
#[tokio::test]
async fn one_new_path_on_two_machines_is_one_file_from_then_on() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut laptop = Machine::of(&fake, &ana, &team, &project).await;
    let mut desk = Machine::of(&fake, &ana, &team, &project).await;
    let plan = "plans/plan.md";
    laptop.put(plan, b"the laptop's");
    desk.put(plan, b"the desk's");
    laptop.pass().await;
    let r = desk.pass().await;
    assert_eq!(r.conflicts, 1, "{r:?}");
    assert_eq!(desk.read(plan).as_deref(), Some(&b"the laptop's"[..]));
    let id = on_server(&fake, &project, plan).unwrap().id;
    assert_eq!(laptop.row(plan).id, id.as_str());
    assert_eq!(desk.row(plan).id, id.as_str(), "the team's file");
    let copy = desk.store.files(&desk.project).unwrap();
    let copy = copy.iter().find(|f| f.path != plan).expect("the copy");
    assert_eq!(copy.conflict_of.as_deref(), Some(id.as_str()));

    // Each saves in turn, and the other one gets it.
    for (n, text) in [b"second", b"third."].into_iter().enumerate() {
        let (from, to) = match n {
            0 => (&mut laptop, &mut desk),
            _ => (&mut desk, &mut laptop),
        };
        from.put(plan, text);
        let r = from.pass().await;
        assert_eq!((r.sent, r.conflicts), (1, 0), "{r:?}");
        to.pass().await;
        assert_eq!(to.read(plan).as_deref(), Some(&text[..]));
        assert_eq!(to.row(plan).base_version, n as i64 + 2);
    }
    assert_eq!(fake.project_files(&project).len(), 2, "the file, one copy");
}

/// A teammate makes a file at `path`, where the team deleted one, with an id of its own. Its id.
async fn made_again(m: &Machine, team: &TeamId, path: &str, text: &[u8]) -> String {
    let (id, sha) = (new_id(), sha256_hex(text));
    let body = local_core::files::push::write_body(path, 0, text, &sha, false, None);
    let reply = m
        .server
        .route::<_, One<api::project::ProjectFileWritten>>(
            "project_file_write",
            &[team.as_str(), &m.project, &id, &new_id()],
            None,
            Some(&body),
        )
        .await;
    assert!(matches!(reply, Reply::Done { .. }), "stored");
    id
}

/// The deleted file `id` is deleted for good.
async fn deleted_for_good(m: &Machine, team: &TeamId, id: &str, seen_version: i64) {
    let reply = m
        .server
        .route::<_, One<api::project::ProjectFilePurged>>(
            "project_file_purge",
            &[team.as_str(), &m.project, id],
            None,
            Some(&api::project::ProjectFilePurge { seen_version }),
        )
        .await;
    assert!(matches!(reply, Reply::Done { .. }), "deleted for good");
}

/// Two machines of Ana with the plan, after the team saved `texts` of it one after the other. The
/// desk is as a rondun before 0.2.21 left it when both had made the file: its plan has an id of its
/// own, up to date at the first `had` versions, and its cursor passed the ones that came after.
async fn left_behind(
    fake: &FakeServer,
    plan: &str,
    texts: &[&str],
    had: usize,
) -> (TeamId, ProjectId, Machine, Machine) {
    let (ana, team, project) = team(fake).await;
    let mut laptop = Machine::of(fake, &ana, &team, &project).await;
    let mut desk = Machine::of(fake, &ana, &team, &project).await;
    for (n, text) in texts.iter().enumerate() {
        laptop.put(plan, text.as_bytes());
        laptop.pass().await;
        if n < had {
            desk.pass().await;
        }
        if n + 1 == had {
            let (id, own) = (desk.row(plan).id, new_id());
            let db = desk.folders.data().join(store::FILE_NAME);
            let db = rusqlite::Connection::open(db).unwrap();
            db.execute_batch(&format!(
                "PRAGMA foreign_keys = OFF;
                 UPDATE project_files SET id = '{own}' WHERE id = '{id}';
                 UPDATE project_file_versions SET file_id = '{own}' WHERE file_id = '{id}';"
            ))
            .unwrap();
        }
    }
    (team, project, laptop, desk)
}

/// The update: the desk's cursor had passed all that the team has, and the store's step puts it back
/// once.
async fn updated(laptop: &mut Machine, desk: &mut Machine) {
    laptop.pass().await;
    let newest = laptop.store.project(&laptop.project).unwrap().cursor;
    desk.store.set_cursor(&desk.project, newest).unwrap();
    let r = desk.pass().await;
    assert_eq!((r.fetched, r.left), (0, 0), "{r:?}");
    desk.store.reset_cursor(&desk.project).unwrap();
}

/// Each of the two saves the plan, and the other one gets it, with no more copies.
async fn go_on_together(plan: &str, laptop: &mut Machine, desk: &mut Machine) {
    for (n, text) in [&b"the laptop goes on"[..], b"and the desk"]
        .into_iter()
        .enumerate()
    {
        let (from, to) = match n {
            0 => (&mut *laptop, &mut *desk),
            _ => (&mut *desk, &mut *laptop),
        };
        from.put(plan, text);
        let r = from.pass().await;
        assert_eq!((r.sent, r.conflicts), (1, 0), "{r:?}");
        to.pass().await;
        for m in [from, to] {
            assert_eq!(m.read(plan).as_deref(), Some(text));
            let r = m.pass().await;
            assert_eq!((r.sent, r.fetched, r.left), (0, 0, 0), "{r:?}");
        }
    }
}

/// The next pass after the update has the team's text. Nothing is sent for it.
#[tokio::test]
async fn a_file_left_behind_under_an_id_of_its_own_catches_up() {
    let fake = FakeServer::start().await;
    let texts = ["first", "second", "third"];
    let (_, project, mut laptop, mut desk) = left_behind(&fake, "plan.md", &texts, 1).await;
    updated(&mut laptop, &mut desk).await;
    assert_eq!(desk.read("plan.md").as_deref(), Some(&b"first"[..]));
    let r = desk.pass().await;
    assert_eq!((r.sent, r.conflicts, r.fetched), (0, 0, 1), "{r:?}");
    assert_eq!(desk.read("plan.md").as_deref(), Some(&b"third"[..]));
    let id = on_server(&fake, &project, "plan.md").unwrap().id;
    assert_eq!(desk.row("plan.md").id, id.as_str());
}

/// The team deleted the file before the update. It goes from the desk too, as it went everywhere,
/// and what is saved there next is the team's file again, on both machines.
#[tokio::test]
async fn a_file_left_behind_that_the_team_deleted_goes_too() {
    for plan in ["plan.md", "personal/plan.md"] {
        let fake = FakeServer::start().await;
        let texts = ["one", "two!", "three"];
        let (_, project, mut laptop, mut desk) = left_behind(&fake, plan, &texts, 3).await;
        laptop.remove(plan);
        laptop.pass().await;
        updated(&mut laptop, &mut desk).await;
        assert_eq!(desk.read(plan).as_deref(), Some(&b"three"[..]));
        // No answer to what the desk asks about its file: it stays as it is, and is asked again.
        fake.lose_answer_once("project_file_versions");
        let r = desk.pass().await;
        assert_eq!((r.fetched, r.left), (0, 1), "{r:?}");
        assert_eq!(desk.read(plan).as_deref(), Some(&b"three"[..]));
        let r = desk.pass().await;
        assert_eq!((r.sent, r.fetched, r.left), (0, 1, 0), "{r:?}");
        assert_eq!(desk.read(plan), None);

        desk.put(plan, b"saved again");
        let r = desk.pass().await;
        assert_eq!((r.sent, r.conflicts), (1, 0), "{r:?}");
        desk.pass().await;
        assert_eq!(desk.read(plan).as_deref(), Some(&b"saved again"[..]));
        laptop.pass().await;
        assert_eq!(laptop.read(plan).as_deref(), Some(&b"saved again"[..]));
        go_on_together(plan, &mut laptop, &mut desk).await;
        let live = |f: &testkit::server::ServerFile| f.state == FileState::Live;
        let files = fake.project_files(&project);
        assert_eq!(files.iter().filter(|f| live(f)).count(), 1);
    }
}

/// The same, and somebody saved the file on the desk before the desk read the team's list again.
/// The save makes a new file of the team, whose versions start at 1, and no older text comes back.
#[tokio::test]
async fn a_save_in_a_file_left_behind_is_not_undone() {
    let fake = FakeServer::start().await;
    let texts = ["one", "two!", "three"];
    let (_, project, mut laptop, mut desk) = left_behind(&fake, "plan.md", &texts, 3).await;
    laptop.remove("plan.md");
    laptop.pass().await;
    updated(&mut laptop, &mut desk).await;
    desk.put("plan.md", b"what the agent saves now");
    for _ in 0..3 {
        desk.pass().await;
        laptop.pass().await;
    }
    for m in [&mut laptop, &mut desk] {
        let text = m.read("plan.md");
        assert_eq!(text.as_deref(), Some(&b"what the agent saves now"[..]));
        let r = m.row("plan.md");
        assert_eq!((r.base_version, r.head_version), (1, 1));
        assert_eq!(r.sync, FileSync::Synced);
    }
    go_on_together("plan.md", &mut laptop, &mut desk).await;
    let new = fake.project_files(&project);
    let new = new.iter().find(|f| f.state == FileState::Live).unwrap();
    assert_eq!(desk.row("plan.md").id, new.id.as_str());
}

/// What a rondun before 0.2.21 did with a save in a file left behind that the team had deleted. The
/// team made a new file of it, with the desk's id and its first version. The desk still had the older
/// file's newest version, whose number is higher, and took that text from its history again.
async fn saved_before_the_update(team: &TeamId, plan: &str, desk: &mut Machine, text: &[u8]) {
    let (row, sha) = (desk.row(plan), sha256_hex(text));
    let old = desk.read(plan).unwrap();
    let base = row.base_version;
    let body = local_core::files::push::write_body(plan, base, text, &sha, false, None);
    let reply = desk
        .server
        .route::<_, One<api::project::ProjectFileWritten>>(
            "project_file_write",
            &[team.as_str(), &desk.project, &row.id, &new_id()],
            None,
            Some(&body),
        )
        .await;
    assert!(matches!(reply, Reply::Done { answer, .. } if answer.view.created));
    let blobs = local_core::files::blobs::Blobs::new(&desk.folders);
    blobs.put(text).unwrap();
    let db = desk.folders.data().join(store::FILE_NAME);
    let db = rusqlite::Connection::open(db).unwrap();
    for (sha, size, by, version) in [
        (sha, text.len(), "folder", 1),
        (sha256_hex(&old), old.len(), "team", base),
    ] {
        db.execute(
            "INSERT INTO project_file_versions (file_id, n, kind, sha256, size, at, made_by,
               server_version)
             SELECT file_id, max(n) + 1, 'write', ?2, ?3, max(at) + 1, ?4, ?5
               FROM project_file_versions WHERE file_id = ?1",
            rusqlite::params![row.id, sha, size as i64, by, version],
        )
        .unwrap();
    }
    assert_eq!(desk.row(plan), row, "up to date with the older file's text");
}

/// The file left behind that the desk saved again before the update, once the laptop has it too and
/// saved it `more` times. Then the update.
async fn saved_and_updated(
    fake: &FakeServer,
    more: usize,
) -> (TeamId, ProjectId, Machine, Machine) {
    let texts = ["one", "two!", "three"];
    let (team, project, mut laptop, mut desk) = left_behind(fake, "plan.md", &texts, 3).await;
    laptop.remove("plan.md");
    laptop.pass().await;
    saved_before_the_update(&team, "plan.md", &mut desk, b"what the agent saved").await;
    laptop.pass().await;
    for text in &["and the laptop", "and once more"][..more] {
        laptop.put("plan.md", text.as_bytes());
        laptop.pass().await;
    }
    updated(&mut laptop, &mut desk).await;
    assert_eq!(desk.read("plan.md").as_deref(), Some(&b"three"[..]));
    (team, project, laptop, desk)
}

/// How often the team saved that file after the desk did. After the second time it has as many
/// versions as the desk knows of the older one.
const SAVES: std::ops::Range<usize> = 0..3;

/// The team deleted the file, and somebody saved it on the desk, before the update. The first pass
/// after it puts the text there that the team has. When an answer is lost, that is one pass later at
/// most, and the older text stays until then.
#[tokio::test]
async fn a_file_left_behind_and_saved_before_the_update_catches_up() {
    let ask = Some("project_file_versions");
    for (more, lost) in [
        (0, None),
        (1, None),
        (2, None),
        (0, ask),
        (1, Some("project_file")),
    ] {
        let why = format!("saved {more} times, lost {lost:?}");
        let fake = FakeServer::start().await;
        let (_, project, _, mut desk) = saved_and_updated(&fake, more).await;
        let files = fake.project_files(&project);
        let its = files.iter().find(|f| f.state == FileState::Live).unwrap();
        let mut fetched = 0;
        if let Some(route) = lost {
            fake.lose_answer_once(route);
            let r = desk.pass().await;
            assert_eq!((r.sent, r.left), (0, 1), "{why}: {r:?}");
            let text = desk.read("plan.md");
            assert!(r.fetched == 1 || text.as_deref() == Some(&b"three"[..]));
            assert_eq!(desk.row("plan.md").sync, FileSync::Synced);
            fetched = r.fetched;
        }
        let r = desk.pass().await;
        assert_eq!((r.sent, r.left), (0, 0), "{why}: {r:?}");
        assert_eq!(fetched + r.fetched, 1, "{why}");
        assert_eq!(desk.read("plan.md"), its.content, "{why}");
        let row = desk.row("plan.md");
        assert_eq!(row.id, its.id.as_str());
        let versions = (row.base_version, row.head_version);
        assert_eq!(versions, (its.version, its.version), "{why}");
        let again = desk.pass().await;
        assert_eq!((again.sent, again.fetched, again.left), (0, 0, 0));
    }
}

/// The same: what the desk saves next is no conflict copy, and the laptop gets it.
#[tokio::test]
async fn what_is_saved_in_such_a_file_after_the_update_is_the_teams() {
    for more in SAVES {
        let fake = FakeServer::start().await;
        let (_, project, mut laptop, mut desk) = saved_and_updated(&fake, more).await;
        desk.pass().await;
        desk.put("plan.md", b"the desk saves");
        let r = desk.pass().await;
        assert_eq!((r.sent, r.conflicts), (1, 0), "{more}: {r:?}");
        desk.pass().await;
        assert_eq!(
            desk.read("plan.md").as_deref(),
            Some(&b"the desk saves"[..])
        );
        laptop.pass().await;
        let got = laptop.read("plan.md");
        assert_eq!(got.as_deref(), Some(&b"the desk saves"[..]));
        let files = fake.project_files(&project);
        assert_eq!(files.len(), 2, "the deleted one and this: {files:?}");
    }
}

/// The same: what the laptop saves next reaches the desk, and they go on together.
#[tokio::test]
async fn what_the_team_saves_in_such_a_file_after_the_update_arrives() {
    for more in SAVES {
        let fake = FakeServer::start().await;
        let (_, _, mut laptop, mut desk) = saved_and_updated(&fake, more).await;
        desk.pass().await;
        laptop.put("plan.md", b"the laptop saves");
        laptop.pass().await;
        desk.pass().await;
        let got = desk.read("plan.md");
        assert_eq!(got.as_deref(), Some(&b"the laptop saves"[..]), "{more}");
        go_on_together("plan.md", &mut laptop, &mut desk).await;
    }
}

/// The same, and the desk saves the file before its first pass after the update. That save was made
/// from the older text: it is a conflict copy, and the team's text is at the path from then on. Also
/// when the save's answer is lost, and the team's list is read while the save is on its way.
#[tokio::test]
async fn a_save_in_such_a_file_right_after_the_update_is_one_copy() {
    for lost in 0..3 {
        let fake = FakeServer::start().await;
        let (_, project, mut laptop, mut desk) = saved_and_updated(&fake, 1).await;
        desk.put("plan.md", b"the desk's edit");
        for _ in 0..lost {
            fake.lose_answer_once("project_file_write");
            desk.pass().await;
            assert!(desk.row("plan.md").write_id.is_some());
        }
        for _ in 0..3 {
            desk.pass().await;
            laptop.pass().await;
        }
        for m in [&mut laptop, &mut desk] {
            let text = m.read("plan.md");
            assert_eq!(text.as_deref(), Some(&b"and the laptop"[..]), "lost {lost}");
            let files = m.store.files(&m.project).unwrap();
            let copies: Vec<_> = files.iter().filter(|f| f.conflict_of.is_some()).collect();
            assert_eq!(copies.len(), 1, "{copies:?}");
            let text = m.read(&copies[0].path);
            assert_eq!(text.as_deref(), Some(&b"the desk's edit"[..]));
        }
        go_on_together("plan.md", &mut laptop, &mut desk).await;
        let files = fake.project_files(&project);
        assert_eq!(files.len(), 3, "the deleted one, this and its copy");
    }
}

/// The same, and the team deleted that file too, maybe for good. It goes from the desk, and what is
/// saved there next is a file of the team again.
#[tokio::test]
async fn such_a_file_that_the_team_deleted_again_goes_too() {
    for (more, purged) in [(0, false), (0, true), (1, false), (1, true)] {
        let fake = FakeServer::start().await;
        let (team, project, mut laptop, mut desk) = saved_and_updated(&fake, more).await;
        let id = laptop.row("plan.md").id;
        laptop.remove("plan.md");
        laptop.pass().await;
        if purged {
            deleted_for_good(&laptop, &team, &id, more as i64 + 2).await;
        }
        let r = desk.pass().await;
        assert_eq!((r.sent, r.left), (0, 0), "{r:?}");
        assert_eq!(desk.read("plan.md"), None);
        desk.put("plan.md", b"saved again");
        for _ in 0..3 {
            desk.pass().await;
            laptop.pass().await;
        }
        for m in [&mut laptop, &mut desk] {
            let text = m.read("plan.md");
            assert_eq!(
                text.as_deref(),
                Some(&b"saved again"[..]),
                "{more} {purged}"
            );
        }
        go_on_together("plan.md", &mut laptop, &mut desk).await;
        let files = fake.project_files(&project);
        let live = files.iter().filter(|f| f.state == FileState::Live);
        assert_eq!(live.count(), 1);
    }
}

/// A team server that has `changes` in its list, and says of anything else that it isn't there. Its
/// address.
async fn lists_only(changes: One<ProjectChanges>) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let none = rules::Refusal::new(rules::Code::NotFound);
    let none = api::error::ErrorBody::from_refusal(&none, None);
    let list = serde_json::to_string(&changes).unwrap();
    let none = serde_json::to_string(&none).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut to, _)) = listener.accept().await {
            let mut asked = Vec::new();
            while !asked.ends_with(b"\r\n\r\n") {
                match to.read_u8().await {
                    Ok(byte) => asked.push(byte),
                    Err(_) => break,
                }
            }
            let asked = String::from_utf8_lossy(&asked).into_owned();
            let (status, body) = match asked.contains("/changes?") {
                true => ("200 OK", &list),
                false => ("404 Not Found", &none),
            };
            let answer = format!(
                "HTTP/1.1 {status}\r\ncontent-type: application/json\r\n\
                 content-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = to.write_all(answer.as_bytes()).await;
        }
    });
    format!("http://{address}")
}

/// A person was out of the team for longer than it keeps their personal files, and is invited again.
/// The team lists what they wrote as gone, and nobody deleted it. The text on their machine can be
/// the only one, so it stays when the list is read again: also when the team had a newer one, and in
/// a file left behind under an id of its own.
#[tokio::test]
async fn a_personal_file_that_the_team_cleared_stays_here() {
    for (newer, own_id) in [(0, false), (1, false), (1, true)] {
        let why = format!("{newer} newer versions, own id {own_id}");
        let fake = FakeServer::start().await;
        let (_, team, project) = team(&fake).await;
        let ben = fake.add_person("ben");
        fake.add_member(&team, &ben, rules::people::Role::Member);
        let mut m = Machine::of(&fake, &ben, &team, &project).await;
        m.put("personal/notes.md", b"what Ben wrote");
        m.pass().await;
        let reply = m
            .server
            .route::<(), One<ProjectChanges>>(
                "project_changes",
                &[team.as_str(), &m.project],
                Some("after=0&limit=100"),
                None,
            )
            .await;
        let Reply::Done { mut answer, .. } = reply else {
            panic!("listed")
        };
        let [file] = &mut answer.view.files[..] else {
            panic!("one file")
        };
        file.status = rules::project_file::FileStatus::Gone.into();
        file.version += newer;
        if own_id {
            file.id = api::common::ProjectFileId::new(new_id());
        }
        let url = lists_only(answer).await;
        m.server = Server::new(
            http_client(&NetConfig::default()).unwrap(),
            &url,
            Some("token".into()),
        );
        m.store.reset_cursor(&m.project).unwrap();
        let before = m.row("personal/notes.md");
        for _ in 0..2 {
            let r = m.pass().await;
            assert_eq!((r.sent, r.fetched, r.left), (0, 0, 0), "{why}: {r:?}");
            let text = m.read("personal/notes.md");
            assert_eq!(text.as_deref(), Some(&b"what Ben wrote"[..]), "{why}");
            assert_eq!(m.row("personal/notes.md"), before, "{why}");
        }
    }
}

/// The team's server is put back to an earlier copy, and the list is read again. The text on a
/// machine can be the only one by then, so it stays. That is also so for a file that began as a
/// conflict copy and that a person kept as a file of its own.
#[tokio::test]
async fn a_text_stays_when_the_teams_server_is_put_back() {
    for kept_copy in [false, true] {
        let fake = FakeServer::start().await;
        let (ana, team, project) = team(&fake).await;
        let mut laptop = Machine::of(&fake, &ana, &team, &project).await;
        let mut desk = Machine::of(&fake, &ana, &team, &project).await;
        let mut path = "plan.md".to_owned();
        laptop.put(&path, b"one");
        laptop.pass().await;
        desk.pass().await;
        if kept_copy {
            laptop.put(&path, b"the laptop's");
            laptop.pass().await;
            desk.put(&path, b"the desk's");
        }
        for _ in 0..2 {
            laptop.pass().await;
            desk.pass().await;
        }
        if kept_copy {
            let files = fake.project_files(&project);
            let copy = files.iter().find(|f| f.conflict_of.is_some());
            let copy = copy.expect("the copy");
            path = copy.path.clone();
            let keep = api::project::ProjectFileResolve {
                write: api::common::FileWriteId::new(new_id()),
                action: rules::project_file::ResolveAction::KeepBoth.into(),
                seen_original: None,
            };
            let reply = laptop
                .server
                .route::<_, serde_json::Value>(
                    "project_file_resolve",
                    &[team.as_str(), project.as_str(), copy.id.as_str()],
                    None,
                    Some(&keep),
                )
                .await;
            assert!(matches!(reply, Reply::Done { .. }), "kept");
        }
        for text in [&b"second"[..], b"and third", b"the newest"] {
            laptop.put(&path, text);
            laptop.pass().await;
            desk.pass().await;
        }
        let file = on_server(&fake, &project, &path).unwrap();
        assert!(file.conflict_of.is_none());
        fake.put_back_project_file(&file.id, 2);
        for m in [&mut laptop, &mut desk] {
            m.store.reset_cursor(&m.project).unwrap();
            for _ in 0..3 {
                m.pass().await;
                let text = m.read(&path);
                assert_eq!(text.as_deref(), Some(&b"the newest"[..]), "{kept_copy}");
            }
        }
    }
}

/// A machine knows a file as deleted, at a later version than the team has, and the team has it: as
/// a rondun before 0.2.21 left one that was saved again. Nothing of it is here that could be lost,
/// so it comes.
#[tokio::test]
async fn a_file_of_the_teams_that_is_known_as_deleted_here_comes() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.put("plan.md", b"one");
    m.pass().await;
    m.put("plan.md", b"two!");
    m.pass().await;
    m.remove("plan.md");
    m.pass().await;
    let row = m.row("plan.md");
    assert_eq!((row.base_version, row.base_deleted), (3, true));
    let id = on_server(&fake, &project, "plan.md").unwrap().id;
    fake.put_back_project_file(&id, 1);
    m.store.reset_cursor(&m.project).unwrap();
    let r = m.pass().await;
    assert_eq!((r.sent, r.fetched, r.left), (0, 1, 0), "{r:?}");
    assert_eq!(m.read("plan.md").as_deref(), Some(&b"one"[..]));
    let row = m.row("plan.md");
    assert_eq!((row.id.as_str(), row.base_version), (id.as_str(), 1));
    m.put("plan.md", b"goes on");
    let r = m.pass().await;
    assert_eq!((r.sent, r.conflicts, r.left), (1, 0, 0), "{r:?}");
    assert_eq!(on_server(&fake, &project, "plan.md").unwrap().version, 2);
}

/// Ben, who is in the team beside its owner, with his machine and the project.
async fn ben_of_the_team(fake: &FakeServer) -> (TestPerson, TeamId, ProjectId, Machine) {
    let (_, team, project) = team(fake).await;
    let ben = fake.add_person("ben");
    fake.add_member(&team, &ben, rules::people::Role::Member);
    let m = Machine::of(fake, &ben, &team, &project).await;
    (ben, team, project, m)
}

/// The team took what Ben saved in a personal file, and the answers were lost, `lost` times. Then he
/// was out of the team for so long that it cleared his files. He is back: his text stays here as any
/// text that the team cleared, the pass goes on with the other files, and what he saves next is a
/// new file of the team.
#[tokio::test]
async fn a_text_whose_answer_was_lost_before_the_team_cleared_it_stays() {
    let mine = "personal/notes.md";
    for (edits, lost) in [(0, 1), (0, 2), (1, 1), (1, 2)] {
        let why = format!("{edits} saved before, {lost} answers lost");
        let fake = FakeServer::start().await;
        let (_, _, project, mut m) = ben_of_the_team(&fake).await;
        m.put("first.md", b"one");
        for _ in 0..edits {
            m.put(mine, b"before");
        }
        m.pass().await;
        m.put(mine, b"what Ben wrote last");
        for _ in 0..lost {
            fake.lose_answer_once("project_file_write");
            m.pass().await;
        }
        let there = on_server(&fake, &project, mine).unwrap();
        assert_eq!(there.version, edits + 1, "{why}: the team stored it");
        assert!(m.row(mine).write_id.is_some(), "{why}");
        fake.clear_personal_file(&there.id);
        m.put("other.md", b"another file");
        for _ in 0..2 {
            let r = m.pass().await;
            assert_eq!((r.left, &r.failed), (0, &None), "{why}: {r:?}");
            assert_eq!(r.skipped.len(), 0, "{why}: {r:?}");
            let text = m.read(mine);
            assert_eq!(text.as_deref(), Some(&b"what Ben wrote last"[..]), "{why}");
        }
        assert!(on_server(&fake, &project, "other.md").is_some(), "{why}");
        let row = m.row(mine);
        assert_eq!((row.sync, row.write_id), (FileSync::Synced, None), "{why}");
        m.put(mine, b"goes on");
        for _ in 0..2 {
            m.pass().await;
        }
        let live = fake.project_files(&project).into_iter();
        let live = live.filter(|f| f.path == mine && f.state == FileState::Live);
        let texts: Vec<_> = live.map(|f| f.content.unwrap()).collect();
        assert_eq!(texts, [b"goes on".to_vec()], "{why}");
        assert_eq!(m.read(mine).as_deref(), Some(&b"goes on"[..]), "{why}");
    }
}

/// A personal file was cleared before its text came to the person's second machine, or before a
/// newer one did. Nothing is missing there: what it has stays, and the pass has nothing left to do.
#[tokio::test]
async fn a_file_cleared_before_its_text_arrived_is_not_waited_for() {
    let mine = "personal/notes.md";
    for had in [false, true] {
        let fake = FakeServer::start().await;
        let (ben, team, project, mut m) = ben_of_the_team(&fake).await;
        let mut second = Machine::of(&fake, &ben, &team, &project).await;
        m.put(mine, b"one");
        m.pass().await;
        if had {
            second.pass().await;
            m.put(mine, b"two!");
            m.pass().await;
        }
        fake.lose_answer_once("project_file");
        let r = second.pass().await;
        assert_eq!((r.fetched, r.left), (0, 1), "{r:?}");
        let there = on_server(&fake, &project, mine).unwrap();
        fake.clear_personal_file(&there.id);
        // Asked in vain, whether the team still has it: asked again.
        fake.lose_answer_once("project_file_versions");
        let r = second.pass().await;
        assert_eq!((r.fetched, r.left), (0, 1), "{r:?}");
        for _ in 0..2 {
            let r = second.pass().await;
            assert_eq!((r.fetched, r.left), (0, 0), "{r:?}");
            let text = had.then_some(&b"one"[..]);
            assert_eq!(second.read(mine).as_deref(), text);
        }
        // What the person saves next is a new file of the team, on both machines.
        m.put(mine, b"goes on");
        for _ in 0..3 {
            m.pass().await;
            second.pass().await;
        }
        assert_eq!(m.read(mine).as_deref(), Some(&b"goes on"[..]));
        let live = fake.project_files(&project).into_iter();
        let live: Vec<_> = live.filter(|f| f.state == FileState::Live).collect();
        if had {
            // The text that stayed there and the new one are both kept.
            let texts = second.store.files(&second.project).unwrap();
            let texts = texts.iter().filter(|f| f.on_disk).count();
            assert!(texts >= 1);
        } else {
            assert_eq!(live.len(), 1, "{live:?}");
            assert_eq!(second.read(mine).as_deref(), Some(&b"goes on"[..]));
        }
    }
}

/// The team deleted a file for good while the desk's conflict with it waited for the text. The desk
/// ends with its own text, as a copy, and nothing is left to do.
#[tokio::test]
async fn a_conflict_ends_when_the_team_deleted_the_file_for_good() {
    for heard_before in [false, true] {
        let fake = FakeServer::start().await;
        let (ana, team, project) = team(&fake).await;
        let mut laptop = Machine::of(&fake, &ana, &team, &project).await;
        let mut desk = Machine::of(&fake, &ana, &team, &project).await;
        let plan = "plan.md";
        laptop.put(plan, b"one");
        laptop.pass().await;
        desk.pass().await;
        laptop.put(plan, b"the laptop's");
        laptop.pass().await;
        desk.put(plan, b"the desk's");
        fake.lose_answer_once("project_file");
        desk.pass().await;
        assert_eq!(desk.row(plan).sync, FileSync::Conflict);
        laptop.remove(plan);
        laptop.pass().await;
        if heard_before {
            // The desk hears of the delete, and doesn't get the text for the conflict.
            fake.lose_answer_once("project_file");
            desk.pass().await;
        }
        let id = on_server(&fake, &project, plan).unwrap().id;
        deleted_for_good(&laptop, &team, id.as_str(), 3).await;
        for _ in 0..3 {
            desk.pass().await;
        }
        let r = desk.pass().await;
        assert_eq!((r.left, r.skipped.len()), (0, 0), "{heard_before}: {r:?}");
        assert_eq!(desk.read(plan), None);
        let files = desk.store.files(&desk.project).unwrap();
        assert!(files.iter().all(|f| f.sync == FileSync::Synced));
        let copy = files.iter().find(|f| f.path != plan).expect("the copy");
        settle(&desk.folder().join(&copy.path));
        desk.pass().await;
        let r = desk.pass().await;
        assert_eq!((r.sent, r.left), (0, 0), "{heard_before}: {r:?}");
        let row = desk.row(&copy.path);
        assert_eq!((row.on_disk, row.base_version), (true, 1));
        let text = desk.read(&copy.path);
        assert_eq!(text.as_deref(), Some(&b"the desk's"[..]));
    }
}

/// A rondun before 0.2.21 left a row under an id of its own, whose file the person removed while its
/// conflict waited. The team has no file of that id, so nothing comes for it and nothing is left.
#[tokio::test]
async fn a_file_that_the_team_never_had_is_not_waited_for() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.put("plan.md", b"one");
    m.pass().await;
    let db = rusqlite::Connection::open(m.folders.data().join(store::FILE_NAME)).unwrap();
    db.execute(
        "INSERT INTO project_files (id, project_id, path, path_key, personal, disk, head_version,
           head_sha256, sync, changed_at)
         VALUES (?1, ?2, 'plan.md', 'plan.md', 0, 'gone', 1, ?3, 'synced', 0)",
        [&new_id(), &m.project, &sha256_hex(b"one")],
    )
    .unwrap();
    m.pass().await;
    let r = m.pass().await;
    assert_eq!((r.sent, r.fetched, r.left), (0, 0, 0), "{r:?}");
    assert_eq!(m.read("plan.md").as_deref(), Some(&b"one"[..]));
    m.put("plan.md", b"goes on");
    let r = m.pass().await;
    assert_eq!((r.sent, r.conflicts, r.left), (1, 0, 0), "{r:?}");
}

/// A file with a secret stays here, and a deleted file of the team at its path needs no place in the
/// folder: the one here keeps its name.
#[tokio::test]
async fn a_held_file_keeps_its_name_beside_a_deleted_one_of_the_team() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut laptop = Machine::of(&fake, &ana, &team, &project).await;
    let mut desk = Machine::of(&fake, &ana, &team, &project).await;
    let secret = b"token = ghp_abcdefghijklmnopqrstuvwxyz0123456789\n";
    desk.put("plan.md", secret);
    desk.pass().await;
    assert_eq!(desk.row("plan.md").held, Some(HeldBack::Secret));
    laptop.put("plan.md", b"the laptop's");
    laptop.pass().await;
    laptop.remove("plan.md");
    laptop.pass().await;
    for _ in 0..2 {
        let r = desk.pass().await;
        assert_eq!(r.left, 0, "{r:?}");
        assert_eq!(desk.read("plan.md").as_deref(), Some(&secret[..]));
    }
    desk.put("plan.md", b"no secret any more");
    for _ in 0..2 {
        desk.pass().await;
        laptop.pass().await;
    }
    for m in [&mut laptop, &mut desk] {
        let text = m.read("plan.md");
        assert_eq!(text.as_deref(), Some(&b"no secret any more"[..]));
        let files = m.store.files(&m.project).unwrap();
        assert_eq!(files.iter().filter(|f| f.on_disk).count(), 1);
    }
    let live = fake.project_files(&project);
    let live = live.iter().filter(|f| f.state == FileState::Live);
    assert_eq!(live.count(), 1);
}

/// The same for a file left behind that was saved again before the update, so the deleted one and the
/// live one of the team are both at its path. An answer is lost after the update.
#[tokio::test]
async fn a_held_file_left_behind_keeps_its_name() {
    let fake = FakeServer::start().await;
    let texts = ["one", "two!", "three"];
    let (team, project, mut laptop, mut desk) = left_behind(&fake, "plan.md", &texts, 3).await;
    laptop.remove("plan.md");
    laptop.pass().await;
    saved_before_the_update(&team, "plan.md", &mut desk, b"saved again").await;
    let secret = b"token = ghp_abcdefghijklmnopqrstuvwxyz0123456789\n";
    desk.put("plan.md", secret);
    updated(&mut laptop, &mut desk).await;
    fake.lose_answer_once("project_file_versions");
    for _ in 0..3 {
        desk.pass().await;
        assert_eq!(desk.read("plan.md").as_deref(), Some(&secret[..]));
    }
    let row = desk.row("plan.md");
    let there = fake.project_files(&project);
    let live = |f: &&testkit::server::ServerFile| f.state == FileState::Live;
    let its = there.iter().find(live).unwrap();
    assert_eq!((row.id.as_str(), row.on_disk), (its.id.as_str(), true));
    assert_eq!((row.held, row.head_version), (Some(HeldBack::Secret), 1));
}

/// The team deleted the file and made another at its path, whose versions start at 1 again: that is
/// the one the desk has from then on. What was saved on the desk meanwhile is a conflict copy.
#[tokio::test]
async fn a_file_left_behind_gives_way_to_the_teams_new_one() {
    // `purged`: the first one was deleted for good.
    for (edited, purged) in [(false, false), (false, true), (true, false), (true, true)] {
        let fake = FakeServer::start().await;
        let texts = ["one", "two!", "three"];
        let (team, project, mut laptop, mut desk) = left_behind(&fake, "plan.md", &texts, 3).await;
        let old = on_server(&fake, &project, "plan.md").unwrap().id;
        laptop.remove("plan.md");
        laptop.pass().await;
        made_again(&laptop, &team, "plan.md", b"made again").await;
        if purged {
            deleted_for_good(&laptop, &team, old.as_str(), 4).await;
        }
        updated(&mut laptop, &mut desk).await;
        if edited {
            desk.put("plan.md", b"the desk's edit");
        }
        for _ in 0..3 {
            desk.pass().await;
            laptop.pass().await;
        }
        let why = format!("edited {edited}, purged {purged}");
        for m in [&mut laptop, &mut desk] {
            let text = m.read("plan.md");
            assert_eq!(text.as_deref(), Some(&b"made again"[..]), "{why}");
            let files = m.store.files(&m.project).unwrap();
            let here: Vec<_> = files.iter().filter(|f| f.on_disk).collect();
            assert_eq!(here.len(), 1 + usize::from(edited), "{why}: {here:?}");
            if let Some(copy) = here.iter().find(|f| f.path != "plan.md") {
                let text = m.read(&copy.path);
                assert_eq!(text.as_deref(), Some(&b"the desk's edit"[..]));
            }
        }
        go_on_together("plan.md", &mut laptop, &mut desk).await;
    }
}

/// The team deleted a file and has another one at its path, which this machine has. When the list is
/// read again it names the deleted one first, with more versions: that says nothing about this one.
#[tokio::test]
async fn a_deleted_file_with_the_path_of_a_live_one_changes_nothing() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    for text in [&b"one"[..], b"two!", b"three"] {
        m.put("a.md", text);
        m.pass().await;
    }
    let old = on_server(&fake, &project, "a.md").unwrap().id;
    assert_eq!(fake.delete_project_file(&ana, &old).0, 200);
    m.pass().await;
    made_again(&m, &team, "a.md", b"made again").await;
    m.pass().await;
    let before = m.row("a.md");
    assert_eq!(m.read("a.md").as_deref(), Some(&b"made again"[..]));
    assert_ne!(before.id, old.as_str());
    m.store.reset_cursor(&m.project).unwrap();
    let r = m.pass().await;
    assert_eq!((r.sent, r.fetched, r.left), (0, 0, 0), "{r:?}");
    assert_eq!(m.row("a.md"), before);
    // The desk never had the deleted one, and its store knows nothing of it.
    let mut desk = Machine::of(&fake, &ana, &team, &project).await;
    desk.pass().await;
    let db = rusqlite::Connection::open(desk.folders.data().join(store::FILE_NAME)).unwrap();
    db.execute("DELETE FROM project_files WHERE id = ?1", [old.as_str()])
        .unwrap();
    let before = desk.row("a.md");
    assert_eq!(before.base_version, 1);
    desk.store.reset_cursor(&desk.project).unwrap();
    let r = desk.pass().await;
    assert_eq!((r.sent, r.fetched, r.left), (0, 0, 0), "{r:?}");
    assert_eq!(desk.row("a.md"), before);
    assert_eq!(desk.read("a.md").as_deref(), Some(&b"made again"[..]));
}

/// The desk can't put a conflict in place yet: the team's text doesn't arrive. The team goes on
/// meanwhile, and the desk has the team's newest once it can, also when that is a delete.
#[tokio::test]
async fn a_conflict_that_waits_ends_with_the_teams_newest() {
    for deleted in [false, true] {
        let fake = FakeServer::start().await;
        let (ana, team, project) = team(&fake).await;
        let mut laptop = Machine::of(&fake, &ana, &team, &project).await;
        let mut desk = Machine::of(&fake, &ana, &team, &project).await;
        let plan = "plans/plan.md";
        laptop.put(plan, b"the laptop's");
        desk.put(plan, b"the desk's");
        laptop.pass().await;
        fake.lose_answer_once("project_file");
        desk.pass().await;
        assert_eq!(desk.row(plan).sync, FileSync::Conflict);
        match deleted {
            true => laptop.remove(plan),
            false => laptop.put(plan, b"second"),
        }
        laptop.pass().await;
        fake.lose_answer_once("project_file");
        desk.pass().await;
        assert_eq!(desk.row(plan).sync, FileSync::Conflict);
        for _ in 0..3 {
            desk.pass().await;
        }
        let want = (!deleted).then_some(&b"second"[..]);
        assert_eq!(desk.read(plan).as_deref(), want);
        let team_has = fake.project_files(&project);
        let its = team_has.iter().find(|f| f.path == plan).unwrap();
        let row = desk.row(plan);
        assert_eq!(
            (row.id.as_str(), row.base_version, row.head_version),
            (its.id.as_str(), 2, 2)
        );
        assert_eq!(row.sync, FileSync::Synced);
        let copy = desk.store.files(&desk.project).unwrap();
        let copy = copy.iter().find(|f| f.path != plan).expect("the copy");
        let text = desk.read(&copy.path);
        assert_eq!(text.as_deref(), Some(&b"the desk's"[..]));
    }
}

/// The team took an edit, and its answer was lost twice. Meanwhile the team deleted the file and
/// made another at its path: that one arrives once the write is settled.
#[tokio::test]
async fn a_file_made_again_arrives_when_a_write_of_the_deleted_one_was_on_its_way() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.put("a.md", b"one");
    m.pass().await;
    m.put("a.md", b"two!");
    fake.lose_answer_once("project_file_write");
    m.pass().await;
    let old = on_server(&fake, &project, "a.md").unwrap();
    assert_eq!((old.version, m.row("a.md").write_id.is_some()), (2, true));
    assert_eq!(fake.delete_project_file(&ana, &old.id).0, 200);
    let new = made_again(&m, &team, "a.md", b"made again").await;
    fake.lose_answer_once("project_file_write");
    for _ in 0..4 {
        m.pass().await;
    }
    assert_eq!(m.read("a.md").as_deref(), Some(&b"made again"[..]));
    let row = m.row("a.md");
    assert_eq!((row.id, row.sync), (new, FileSync::Synced));
}

/// The team made a file again where it had deleted one, and its text doesn't arrive at first. What
/// is saved at the path here meanwhile is a copy of the new one, and the new one's text is there.
#[tokio::test]
async fn a_save_where_the_teams_new_file_is_still_to_come_is_a_copy_of_it() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut laptop = Machine::of(&fake, &ana, &team, &project).await;
    let mut desk = Machine::of(&fake, &ana, &team, &project).await;
    laptop.put("a.md", b"one");
    laptop.pass().await;
    desk.pass().await;
    laptop.remove("a.md");
    laptop.pass().await;
    let new = made_again(&laptop, &team, "a.md", b"made again").await;
    // The new one has more versions than the desk knows of the deleted one.
    for text in [&b"and again"[..], b"and once more"] {
        laptop.pass().await;
        laptop.put("a.md", text);
        laptop.pass().await;
    }
    desk.pass().await;
    fake.lose_answer_once("project_file");
    let r = desk.pass().await;
    assert_eq!((r.fetched, r.left), (0, 1), "{r:?}");
    desk.put("a.md", b"the desk's");
    for _ in 0..3 {
        desk.pass().await;
        laptop.pass().await;
    }
    for m in [&mut laptop, &mut desk] {
        assert_eq!(m.read("a.md").as_deref(), Some(&b"and once more"[..]));
        assert_eq!(m.row("a.md").id, new);
        let files = m.store.files(&m.project).unwrap();
        let copy = files.iter().find(|f| f.path != "a.md").expect("the copy");
        let text = m.read(&copy.path);
        assert_eq!(text.as_deref(), Some(&b"the desk's"[..]));
    }
    go_on_together("a.md", &mut laptop, &mut desk).await;
}

/// A change that has to be seen again doesn't bring back the ones before it.
#[tokio::test]
async fn the_changes_before_one_that_waits_are_not_read_again() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut laptop = Machine::of(&fake, &ana, &team, &project).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    laptop.put("a.md", b"one");
    laptop.pass().await;
    m.pass().await;
    let start = m.store.project(&m.project).unwrap().cursor;
    laptop.put("before.md", b"before");
    laptop.pass().await;
    laptop.remove("a.md");
    laptop.pass().await;
    made_again(&laptop, &team, "a.md", b"made again").await;
    laptop.put("after.md", b"after");
    laptop.pass().await;
    let r = m.pass().await;
    assert_eq!(r.left, 1, "{r:?}");
    assert_eq!(m.store.project(&m.project).unwrap().cursor, start + 2);
    assert_eq!(m.read("after.md").as_deref(), Some(&b"after"[..]));
    let r = m.pass().await;
    assert_eq!((r.left, r.fetched), (0, 1), "{r:?}");
    assert_eq!(m.read("a.md").as_deref(), Some(&b"made again"[..]));
    let newest = fake.project_files(&project).len() as i64 + 1;
    assert_eq!(m.store.project(&m.project).unwrap().cursor, newest);
}

/// An edit of a file that the team deleted meanwhile, while another one took its path: the team has
/// one live file there, and the edit is a conflict copy of it.
#[tokio::test]
async fn an_edit_of_a_deleted_file_whose_path_is_taken_is_a_copy_of_the_new_one() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    for text in [&b"one"[..], b"two!", b"three"] {
        m.put("a.md", text);
        m.pass().await;
    }
    let old = on_server(&fake, &project, "a.md").unwrap().id;
    assert_eq!(fake.delete_project_file(&ana, &old).0, 200);
    made_again(&m, &team, "a.md", b"made again").await;
    m.put("a.md", b"an edit of the old one");
    let r = m.pass().await;
    assert_eq!(r.conflicts, 1, "{r:?}");
    m.pass().await;
    let files = fake.project_files(&project);
    let live: Vec<_> = files
        .iter()
        .filter(|f| f.state == FileState::Live)
        .collect();
    assert_eq!(live.len(), 2, "{live:?}");
    let new = live.iter().find(|f| f.path == "a.md").unwrap();
    assert_eq!(m.read("a.md").as_deref(), Some(&b"made again"[..]));
    let row = m.row("a.md");
    assert_eq!((row.id.as_str(), row.base_version), (new.id.as_str(), 1));
    let copy = live.iter().find(|f| f.path != "a.md").unwrap();
    assert_eq!(copy.conflict_of.as_ref(), Some(&new.id));
    let text = m.read(&copy.path);
    assert_eq!(text.as_deref(), Some(&b"an edit of the old one"[..]));
}

/// The team deleted a file, and somebody made another one at its path, while this machine was off.
/// The new one arrives, though the old one still lies in the folder when it is heard of.
#[tokio::test]
async fn a_file_made_again_where_the_team_deleted_one_arrives() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.put("a.md", b"one");
    m.pass().await;
    m.put("a.md", b"two");
    m.pass().await;
    let old = on_server(&fake, &project, "a.md").unwrap();
    assert_eq!(fake.delete_project_file(&ana, &old.id).0, 200);
    let new = made_again(&m, &team, "a.md", b"made again").await;
    m.pass().await;
    m.pass().await;
    assert_eq!(m.read("a.md").as_deref(), Some(&b"made again"[..]));
    let row = m.row("a.md");
    assert_eq!(
        (row.id.as_str(), row.sync),
        (new.as_str(), FileSync::Synced)
    );
    let again = m.pass().await;
    assert_eq!((again.sent, again.fetched), (0, 0), "{again:?}");
}

#[tokio::test]
async fn an_answer_that_was_lost_is_asked_again_with_the_same_write_id() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass().await;
    m.put("a.md", b"one");
    // The write is claimed, and the server can't be reached.
    fake.set_reachable(false);
    let r = m.pass().await;
    assert_eq!(r.sent, 0);
    let row = m.row("a.md");
    let write = row.write_id.clone().expect("the write is claimed");
    // The request had arrived after all: the server stored it, and its answer was lost.
    fake.set_reachable(true);
    let body =
        local_core::files::push::write_body("a.md", 0, b"one", &sha256_hex(b"one"), false, None);
    let Reply::Done { .. } = m
        .server
        .route::<_, One<api::project::ProjectFileWritten>>(
            "project_file_write",
            &[team.as_str(), project.as_str(), &row.id, &write],
            None,
            Some(&body),
        )
        .await
    else {
        panic!("stored");
    };
    // The next pass sends the same write again, and the server answers as before.
    let r = m.pass().await;
    assert_eq!(r.sent, 1, "{r:?}");
    let f = on_server(&fake, &project, "a.md").unwrap();
    assert_eq!(f.version, 1, "one version, not two");
    assert_eq!(m.row("a.md").sync, FileSync::Synced);
}

#[tokio::test]
async fn a_delete_that_meets_a_newer_edit_brings_the_file_back() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.put("a.md", b"one");
    m.pass().await;
    let bob = fake.add_person("bob");
    fake.add_member(&team, &bob, rules::people::Role::Member);
    fake.save_project_file(&bob, &project, "a.md", b"bob's", 1);
    m.remove("a.md");
    m.pass().await;
    // The delete is dropped and the team's newer file comes back.
    assert_eq!(
        on_server(&fake, &project, "a.md").unwrap().state,
        rules::project_file::FileState::Live
    );
    if m.read("a.md").is_none() {
        m.pass().await;
    }
    assert_eq!(m.read("a.md").as_deref(), Some(&b"bob's"[..]));
    assert_eq!(m.row("a.md").sync, FileSync::Synced);
}

#[tokio::test]
async fn not_member_moves_the_project_to_leaving_and_keeps_personal_files_and_unsent_edits() {
    let fake = FakeServer::start().await;
    let ana = fake.add_person("ana");
    let bob = fake.add_person("bob");
    let team = fake.add_team(&ana);
    fake.add_member(&team, &bob, rules::people::Role::Member);
    let project = fake.add_project(&team, "shop");
    let mut m = Machine::of(&fake, &bob, &team, &project).await;
    m.put("shared.md", b"team");
    m.put("edited.md", b"v1");
    m.put("personal/mine.md", b"bob's own");
    m.pass().await;
    // An edit not sent yet, then bob leaves the team.
    fake.set_reachable(false);
    m.put("edited.md", b"v2, never sent");
    m.pass().await;
    fake.set_reachable(true);
    fake.remove_member(&team, &bob);
    m.pass().await;
    let p = m.store.project(&m.project).unwrap();
    assert_eq!(p.home, Home::Machine, "left, then cleared");
    assert_eq!(
        m.read("shared.md"),
        None,
        "a clean copy of the team's file goes"
    );
    assert_eq!(m.read("edited.md").as_deref(), Some(&b"v2, never sent"[..]));
    assert_eq!(
        m.read("personal/mine.md").as_deref(),
        Some(&b"bob's own"[..])
    );
}

#[tokio::test]
async fn a_project_of_this_machine_sends_nothing() {
    let fake = FakeServer::start().await;
    let home = Temp::new();
    let folders = folders(&home.0);
    let mut store = open_store(&folders);
    let p = store.create_project(&new_id(), "notes", "notes").unwrap();
    let folder = folder_of(&folders, &p);
    let server = Server::new(http_client(&NetConfig::default()).unwrap(), &fake.url, None);
    pass(&mut store, &folders, &p.id, Some(&server), &options()).await;
    std::fs::write(folder.join("a.md"), b"local").unwrap();
    settle(&folder.join("a.md"));
    let r = pass(&mut store, &folders, &p.id, Some(&server), &options()).await;
    assert_eq!((r.changed, r.sent), (1, 0), "{r:?}");
    assert_eq!(fake.count("project_file_write"), 0);
    assert_eq!(
        store.file_at(&p.id, "a.md").unwrap().unwrap().sync,
        FileSync::Pending
    );
}

#[tokio::test]
async fn a_fetch_cut_short_after_the_file_was_replaced_finishes_without_a_conflict() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.put("a.md", b"one");
    m.pass().await;
    let bob = fake.add_person("bob");
    fake.add_member(&team, &bob, rules::people::Role::Member);
    fake.save_project_file(&bob, &project, "a.md", b"bob's", 1);
    // The fetch recorded the head and replaced the file, then the process died before the row
    // was moved.
    let Reply::Done { answer, .. } = m
        .server
        .route::<(), One<api::project::ProjectChanges>>(
            "project_changes",
            &[team.as_str(), project.as_str()],
            Some("after=0&limit=500"),
            None,
        )
        .await
    else {
        panic!("changes");
    };
    for v in &answer.view.files {
        m.store.record_head(&m.project, v, false).unwrap();
    }
    m.put("a.md", b"bob's");
    let r = m.pass().await;
    assert_eq!((r.sent, r.conflicts), (0, 0), "{r:?}");
    assert_eq!(r.fetched, 1, "{r:?}");
    assert_eq!(m.row("a.md").sync, FileSync::Synced);
    assert!(
        fake.project_files(&project)
            .iter()
            .all(|f| f.conflict_of.is_none())
    );
}

/// Up to where a late save got before the process died.
#[derive(Clone, Copy, Debug)]
enum CrashAfter {
    Answer,
    Copy,
    Original,
}

async fn stale_send_cut_short(at: CrashAfter) {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.put("a.md", b"one");
    m.pass().await;
    let bob = fake.add_person("bob");
    fake.add_member(&team, &bob, rules::people::Role::Member);
    fake.save_project_file(&bob, &project, "a.md", b"bob's", 1);
    m.put("a.md", b"ana's");
    // The scan records the edit; the send is made by hand, so the crash can come anywhere.
    m.pass_with(&PassOptions {
        push: false,
        pull: false,
        ..options()
    })
    .await;
    let row = m.row("a.md");
    let write = m
        .store
        .claim_write(&row.id, &new_id())
        .unwrap()
        .expect("a write");
    let body = local_core::files::push::write_body(
        "a.md",
        write.base_version,
        b"ana's",
        write.sha256.as_deref().unwrap(),
        false,
        None,
    );
    let sent = local_core::files::push::sort_write(
        m.server
            .route(
                "project_file_write",
                &[team.as_str(), project.as_str(), &row.id, &write.write_id],
                None,
                Some(&body),
            )
            .await,
    );
    let local_core::files::push::Sent::Stale {
        body,
        copy: Some(copy),
        ..
    } = sent
    else {
        panic!("a late save is stale: {sent:?}");
    };
    m.store
        .settle_write(
            &write.write_id,
            rules::project_file::SyncMove::Stale,
            &store::WriteAnswer::Refused(body),
        )
        .unwrap();
    if matches!(at, CrashAfter::Copy | CrashAfter::Original) {
        m.put(&copy.path, b"ana's");
    }
    if matches!(at, CrashAfter::Original) {
        m.put("a.md", b"bob's");
    }
    // The core starts again.
    let r = m.pass().await;
    assert_eq!(r.stopped, None, "{at:?}: {r:?}");
    assert_eq!(m.read("a.md").as_deref(), Some(&b"bob's"[..]), "{at:?}");
    assert_eq!(m.read(&copy.path).as_deref(), Some(&b"ana's"[..]), "{at:?}");
    assert_eq!(m.row("a.md").sync, FileSync::Synced, "{at:?}");
    assert_eq!(m.row(&copy.path).sync, FileSync::Synced, "{at:?}");
    let copies = fake
        .project_files(&project)
        .into_iter()
        .filter(|f| f.conflict_of.is_some())
        .count();
    assert_eq!(copies, 1, "{at:?}");
    let again = m.pass().await;
    assert_eq!((again.sent, again.conflicts), (0, 0), "{at:?}: {again:?}");
}

#[tokio::test]
async fn a_stale_send_cut_short_after_the_answer_finishes() {
    stale_send_cut_short(CrashAfter::Answer).await;
}

#[tokio::test]
async fn a_stale_send_cut_short_after_the_copy_finishes() {
    stale_send_cut_short(CrashAfter::Copy).await;
}

#[tokio::test]
async fn a_stale_send_cut_short_after_the_original_finishes() {
    stale_send_cut_short(CrashAfter::Original).await;
}

#[tokio::test]
async fn the_cores_round_passes_over_each_followed_project_and_says_which_changed() {
    let home = Temp::new();
    let folders = folders(&home.0);
    let mut store = open_store(&folders);
    let p = store.create_project(&new_id(), "notes", "notes").unwrap();
    let local = std::sync::Arc::new(local_core::stored::StoreLocal::new(
        open_store(&folders),
        local_core::daemon::system_now,
    ));
    let core =
        local_core::run::Core::new(local, Box::new(|| Ok(None)), local_core::daemon::system_now);
    let _ = core
        .files
        .set(local_core::run::FilesCtx::new(store, folders.clone()));
    let mut changed = core.files_changed.subscribe();
    core.files_round().await;
    let folder = folders.projects().join("notes");
    assert!(folder.join(".rondun-project").is_file());
    std::fs::write(folder.join("a.md"), b"one").unwrap();
    settle(&folder.join("a.md"));
    core.files_round().await;
    assert_eq!(changed.try_recv().unwrap().as_str(), p.id);
}

#[tokio::test]
async fn a_device_name_is_held_back() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass().await;
    let at = m.folder().join("aux.md");
    // Windows can't make such a file at all: nothing to hold back there.
    if std::fs::write(&at, b"x").is_err() {
        return;
    }
    settle(&at);
    let r = m.pass().await;
    assert_eq!(r.sent, 0, "{r:?}");
    assert_eq!(m.row("aux.md").held, Some(HeldBack::BadName));
    assert!(on_server(&fake, &project, "aux.md").is_none());
}

#[tokio::test]
async fn two_names_that_differ_by_case_are_one_file() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.put("Notes.md", b"one");
    m.pass().await;
    let folder = m.folder();
    std::fs::write(folder.join("notes.md"), b"two").unwrap();
    settle(&folder.join("notes.md"));
    let ignores_case = std::fs::read(folder.join("Notes.md")).unwrap() == b"two";
    let r = m.pass().await;
    if ignores_case {
        // One file, which keeps its name: the edit is sent as Notes.md.
        assert_eq!(r.sent, 1, "{r:?}");
        let files = fake.project_files(&project);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "Notes.md");
        assert_eq!(files[0].content.as_deref(), Some(&b"two"[..]));
    } else {
        // Two files on this disk: the second is held back, never sent.
        assert_eq!(r.sent, 0, "{r:?}");
        assert_eq!(m.row("notes.md").held, Some(HeldBack::BadName));
        assert_eq!(fake.project_files(&project).len(), 1);
    }
}

#[tokio::test]
async fn a_shared_project_joins_its_team_and_then_sends_its_files() {
    let fake = FakeServer::start().await;
    let ana = fake.add_person("ana");
    let team = fake.add_team(&ana);
    let home = Temp::new();
    let folders = folders(&home.0);
    let mut store = open_store(&folders);
    let token = fake.add_machine(&ana, &MachineId::new(new_id()), "anas-mac");
    let server = Server::new(
        http_client(&NetConfig::default()).unwrap(),
        &fake.url,
        Some(token),
    );
    let p = store.create_project(&new_id(), "notes", "notes").unwrap();
    pass(&mut store, &folders, &p.id, Some(&server), &options()).await;
    let at = folder_of(&folders, &p).join("a.md");
    std::fs::write(&at, b"made alone").unwrap();
    settle(&at);
    let r = pass(&mut store, &folders, &p.id, Some(&server), &options()).await;
    assert_eq!(r.sent, 0, "a project of this machine sends nothing");
    local_core::files::views::share(
        &mut store,
        &folders,
        &p.id,
        &api::project::ProjectShare { team: team.clone() },
        rules::actions::Surface::App,
    )
    .unwrap();
    let r = pass(&mut store, &folders, &p.id, Some(&server), &options()).await;
    assert_eq!(r.stopped, None, "{r:?}");
    let now = store.project(&p.id).unwrap();
    assert_eq!(now.home, Home::Team);
    assert_eq!(r.sent, 1, "{r:?}");
    let pid = ProjectId::new(&p.id);
    assert_eq!(
        on_server(&fake, &pid, "a.md").unwrap().content.as_deref(),
        Some(&b"made alone"[..])
    );
}

/// A share the team refuses for any reason that will not change on a retry (here a 400) moves
/// the project back to this machine and keeps why; a "not now" (a 503) leaves it joining.
/// Before, only `name_taken` and `not_allowed` counted, and any other refusal left it joining
/// with nothing shown.
#[tokio::test]
async fn a_share_the_team_refuses_for_good_is_kept_and_a_wait_is_not() {
    let fake = FakeServer::start().await;
    let ana = fake.add_person("ana");
    let team = fake.add_team(&ana);
    let home = Temp::new();
    let folders = folders(&home.0);
    let mut store = open_store(&folders);
    let token = fake.add_machine(&ana, &MachineId::new(new_id()), "anas-mac");
    let server = Server::new(
        http_client(&NetConfig::default()).unwrap(),
        &fake.url,
        Some(token),
    );
    let p = store.create_project(&new_id(), "notes", "notes").unwrap();
    let share = |store: &mut store::Store| {
        local_core::files::views::share(
            store,
            &folders,
            &p.id,
            &api::project::ProjectShare { team: team.clone() },
            rules::actions::Surface::App,
        )
        .unwrap()
    };
    share(&mut store);
    fake.refuse_once(
        "project",
        rules::Refusal::with_message(rules::Code::Unavailable, "Not now."),
    );
    pass(&mut store, &folders, &p.id, Some(&server), &options()).await;
    assert_eq!(store.project(&p.id).unwrap().home, Home::Joining, "a wait");
    fake.refuse_once(
        "project",
        rules::Refusal::with_message(rules::Code::BadInput, "That name can't be used."),
    );
    let r = pass(&mut store, &folders, &p.id, Some(&server), &options()).await;
    assert_eq!(
        r.stopped.as_ref().map(|s| s.message.as_str()),
        Some("That name can't be used.")
    );
    let now = store.project(&p.id).unwrap();
    assert_eq!(now.home, Home::Machine);
    assert_eq!(
        now.share_refused
            .as_ref()
            .and_then(|v| v["message"].as_str()),
        Some("That name can't be used.")
    );
    // The next pass keeps it; the next share clears it and goes through.
    pass(&mut store, &folders, &p.id, Some(&server), &options()).await;
    assert!(store.project(&p.id).unwrap().share_refused.is_some());
    share(&mut store);
    pass(&mut store, &folders, &p.id, Some(&server), &options()).await;
    let now = store.project(&p.id).unwrap();
    assert_eq!(now.home, Home::Team);
    assert_eq!(now.share_refused, None);
}

/// A sandbox's pass over a shortcut's source: nothing is sent, the folder is never treated as
/// deleted, and with `pull` the team's version comes back.
fn read_only(push: bool, pull: bool) -> PassOptions {
    PassOptions {
        read_only: true,
        push,
        pull,
        ..sandbox()
    }
}

/// Plan 07, 6.3: an agent that changes a read-only file anyway gets the team's version back at
/// the next pull, even when the team has nothing newer, and its bytes are kept in the blob
/// folder.
async fn read_only_edit_is_put_back(turn_end_first: bool) {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let bob = fake.add_person("bob");
    fake.add_member(&team, &bob, rules::people::Role::Member);
    let (status, _) = fake.save_project_file(&bob, &project, "design/logo.md", b"the logo", 0);
    assert_eq!(status, 200);
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    // The sandbox starts: the source is fetched.
    let r = m.pass_with(&read_only(false, true)).await;
    assert_eq!(r.fetched, 1, "{r:?}");
    assert_eq!(m.read("design/logo.md").as_deref(), Some(&b"the logo"[..]));
    // The agent changes it anyway.
    m.put("design/logo.md", b"the agent's logo");
    if turn_end_first {
        let r = m.pass_with(&read_only(true, false)).await;
        assert_eq!(r.sent, 0, "{r:?}");
        let row = m.row("design/logo.md");
        assert_eq!(
            (row.sync, row.held),
            (FileSync::HeldBack, Some(HeldBack::ReadOnly))
        );
    }
    // The next pull: the team has nothing newer, and its version comes back.
    let r = m.pass_with(&read_only(false, true)).await;
    assert_eq!(r.stopped, None, "{r:?}");
    assert_eq!(
        m.read("design/logo.md").as_deref(),
        Some(&b"the logo"[..]),
        "{r:?}"
    );
    let row = m.row("design/logo.md");
    assert_eq!((row.sync, row.held), (FileSync::Synced, None));
    assert_eq!(row.disk_sha256, row.base_sha256);
    let blobs = local_core::files::blobs::Blobs::new(&m.folders);
    assert!(blobs.has(&sha256_hex(b"the agent's logo")));
    // Nothing of the agent's reached the server.
    let on = on_server(&fake, &project, "design/logo.md").unwrap();
    assert_eq!(on.content.as_deref(), Some(&b"the logo"[..]));
    // Another pull changes nothing.
    let r = m.pass_with(&read_only(false, true)).await;
    assert_eq!((r.fetched, r.changed), (0, 0), "{r:?}");
}

#[tokio::test]
async fn a_read_only_file_held_back_at_turn_end_is_put_back_at_the_next_pull() {
    read_only_edit_is_put_back(true).await;
}

#[tokio::test]
async fn a_read_only_file_changed_between_two_pulls_is_put_back() {
    read_only_edit_is_put_back(false).await;
}

/// The team saves a newer version while the agent's change is held back: the newer one replaces
/// it.
#[tokio::test]
async fn a_read_only_file_held_back_takes_the_teams_newer_version() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let bob = fake.add_person("bob");
    fake.add_member(&team, &bob, rules::people::Role::Member);
    fake.save_project_file(&bob, &project, "design/logo.md", b"v1", 0);
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass_with(&read_only(false, true)).await;
    m.put("design/logo.md", b"the agent's logo");
    m.pass_with(&read_only(true, false)).await;
    fake.save_project_file(&bob, &project, "design/logo.md", b"v2", 1);
    let r = m.pass_with(&read_only(false, true)).await;
    assert_eq!(r.stopped, None, "{r:?}");
    assert_eq!(
        m.read("design/logo.md").as_deref(),
        Some(&b"v2"[..]),
        "{r:?}"
    );
    assert_eq!(m.row("design/logo.md").sync, FileSync::Synced);
}

/// A pass that fails (here: a file's kept bytes went missing, so it can't be sent) says so in
/// the core's log, once, with the project and the file, and the project reads as stopped, not
/// as up to date, until a pass runs through again.
#[tokio::test]
async fn a_pass_that_fails_is_logged_once_and_the_project_reads_as_stopped() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.put("a.md", b"one");
    m.pass_with(&PassOptions {
        push: false,
        ..options()
    })
    .await;
    let blobs = local_core::files::blobs::Blobs::new(&m.folders);
    let blob = blobs.path(&sha256_hex(b"one")).unwrap();
    std::fs::remove_file(&blob).unwrap();

    let Machine {
        _home,
        folders,
        store,
        server,
        project: id,
    } = m;
    let lines = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let kept = lines.clone();
    let local = std::sync::Arc::new(local_core::stored::StoreLocal::new(
        open_store(&folders),
        local_core::daemon::system_now,
    ));
    let core = local_core::run::Core::new(
        local,
        Box::new(move || Ok(Some(server.clone()))),
        local_core::daemon::system_now,
    );
    let _ = core.files.set(
        local_core::run::FilesCtx::new(store, folders.clone())
            .logging_to(move |line| kept.lock().unwrap().push(line.to_owned())),
    );
    core.files_round().await;
    core.files_round().await;
    let said = lines.lock().unwrap().clone();
    assert_eq!(said.len(), 1, "once, not at every pass: {said:?}");
    assert!(
        said[0].contains("shop") && said[0].contains(&id),
        "{said:?}"
    );
    assert!(said[0].contains("a.md"), "{said:?}");
    // What the desktop and `rondun files` read.
    let stopped = |folders: &platform::Folders| {
        let mut s = open_store(folders);
        local_core::files::views::projects(&mut s, folders, rules::actions::Surface::App)
            .map(local_core::files::views::projects_answer)
            .unwrap()
            .projects
            .into_iter()
            .find(|p| p.project.id.as_str() == id)
            .unwrap()
            .stopped
    };
    let why = stopped(&folders).expect("the project reads as stopped");
    assert!(why.message.contains("a.md"), "{why:?}");
    // The bytes come back: the next pass runs through, and the project runs again.
    blobs.put(b"one").unwrap();
    core.files_round().await;
    assert_eq!(stopped(&folders), None);
    assert_eq!(
        on_server(&fake, &project, "a.md")
            .unwrap()
            .content
            .as_deref(),
        Some(&b"one"[..])
    );
    let said = lines.lock().unwrap().clone();
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(said[1].contains("runs again"), "{said:?}");
}

/// A repository of this machine, joined to `team` as the server's `server_repo`, whose project
/// is `project`.
fn joined_repository(m: &mut Machine, team: &TeamId, server_repo: &api::RepositoryId) -> String {
    let now = rules::Millis(1);
    let repo = m
        .store
        .ensure_repository(
            &store::RepositorySpec {
                root_key: "github:1001".into(),
                name: "shop-web".into(),
            },
            now,
        )
        .unwrap()
        .id;
    let seq = m.store.start_join(&repo, team.as_str(), &[], now).unwrap();
    m.store
        .join_answered(
            seq,
            &api::requests::JoinAnswer {
                server_time: api::Time(1),
                repository: server_repo.clone(),
                items: vec![],
                skipped: Vec::new(),
            },
            now,
        )
        .unwrap();
    let project = m.project.clone();
    m.store
        .set_repository_project(&repo, &project, None)
        .unwrap();
    repo
}

/// Plan 07, 3.4 and 3.9: a shortcut made in the browser after this machine joined reaches it at
/// the next pass, and its source is followed; once it is removed, the source isn't followed
/// any more, and a stale answer never brings the shortcut back.
#[tokio::test]
async fn a_shortcut_made_after_joining_arrives_and_a_removed_one_goes() {
    let fake = FakeServer::start().await;
    let (ana, team, shop) = team(&fake).await;
    let server_repo = fake.add_repository(&team, "shop-web");
    fake.set_repository_project(&server_repo, &shop);
    let brand = fake.add_project(&team, "brand");
    fake.save_project_file(&ana, &brand, "design/logo.md", b"logo", 0);
    let mut m = Machine::of(&fake, &ana, &team, &shop).await;
    let repo = joined_repository(&mut m, &team, &server_repo);
    m.pass().await;
    assert!(m.store.shortcuts(&repo).unwrap().is_empty());

    // Made in the browser, after the join.
    let id = fake.add_shortcut(&ana, &server_repo, &brand, "design/");
    m.pass().await;
    let shortcuts = m.store.shortcuts(&repo).unwrap();
    assert_eq!(shortcuts.len(), 1, "{shortcuts:?}");
    assert_eq!(shortcuts[0].source_project_id, brand.as_str());
    let source = m.store.project(brand.as_str()).expect("brand is kept here");
    assert_eq!(source.follow, rules::project::Follow::On);
    // Its own pass fetches its files.
    pass(
        &mut m.store,
        &m.folders,
        brand.as_str(),
        Some(&m.server),
        &options(),
    )
    .await;
    let folder = folder_of(&m.folders, &m.store.project(brand.as_str()).unwrap());
    assert_eq!(
        std::fs::read(folder.join("design/logo.md")).unwrap(),
        b"logo"
    );

    // Removed in the browser: at the next pass it is removed here, and brand isn't followed.
    fake.remove_shortcut(&id);
    m.pass().await;
    let shortcuts = m.store.shortcuts(&repo).unwrap();
    assert!(
        shortcuts
            .iter()
            .all(|s| s.status == rules::project::ShortcutStatus::Removed),
        "{shortcuts:?}"
    );
    assert_eq!(
        m.store.project(brand.as_str()).unwrap().follow,
        rules::project::Follow::Off
    );
}

/// Plan 07, 3.3: an admin moves the repository to another project. This machine follows the
/// new project. The team still lists the old one, so it stays the team's here with its files: an
/// edit made in it is sent to it, and nothing of it to the new one.
#[tokio::test]
async fn a_repository_moved_to_another_project_follows_it_and_keeps_the_old() {
    let fake = FakeServer::start().await;
    let (ana, team, shop) = team(&fake).await;
    let server_repo = fake.add_repository(&team, "shop-web");
    fake.set_repository_project(&server_repo, &shop);
    fake.save_project_file(&ana, &shop, "notes/a.md", b"a", 0);
    let web = fake.add_project(&team, "web");
    fake.save_project_file(&ana, &web, "web.md", b"web", 0);
    let mut m = Machine::of(&fake, &ana, &team, &shop).await;
    let repo = joined_repository(&mut m, &team, &server_repo);
    m.pass().await;
    assert_eq!(m.read("notes/a.md").as_deref(), Some(&b"a"[..]));
    let old_folder = m.folder();
    // Made here while the core was down: never sent.
    m.put("mine.md", b"mine");

    fake.set_repository_project(&server_repo, &web);
    m.pass().await;
    let now_in = m.store.project_of(&repo).unwrap().expect("a project");
    assert_eq!(now_in.id, web.as_str());
    assert_eq!(now_in.follow, rules::project::Follow::On);
    let old = m.store.project(shop.as_str()).unwrap();
    assert_eq!(old.home, Home::Team, "{old:?}");
    assert_eq!(std::fs::read(old_folder.join("notes/a.md")).unwrap(), b"a");
    assert_eq!(std::fs::read(old_folder.join("mine.md")).unwrap(), b"mine");
    // The new project's own pass fetches its files and sends nothing of the old one.
    pass(
        &mut m.store,
        &m.folders,
        web.as_str(),
        Some(&m.server),
        &options(),
    )
    .await;
    let web_folder = folder_of(&m.folders, &m.store.project(web.as_str()).unwrap());
    assert_eq!(std::fs::read(web_folder.join("web.md")).unwrap(), b"web");
    let paths: Vec<String> = fake
        .project_files(&web)
        .into_iter()
        .map(|f| f.path)
        .collect();
    assert_eq!(paths, ["web.md"]);
    assert!(on_server(&fake, &shop, "mine.md").is_some());
}

/// Plan 07, 3.2: a person leaves the team while their core is down, after editing a team file
/// and removing another. The leaving pass records both first, so the edited file stays as this
/// machine's and the project ends `machine`, never stuck at `leaving`.
#[tokio::test]
async fn leaving_after_edits_made_while_the_core_was_down_finishes() {
    let fake = FakeServer::start().await;
    let ana = fake.add_person("ana");
    let carla = fake.add_person("carla");
    let team = fake.add_team(&ana);
    fake.add_member(&team, &carla, rules::people::Role::Member);
    let project = fake.add_project(&team, "shop");
    let mut m = Machine::of(&fake, &carla, &team, &project).await;
    m.put("notes/draft.md", b"v1");
    m.put("notes/gone.md", b"gone");
    m.put("shared.md", b"team");
    m.put("personal/mine.md", b"carla's own");
    m.pass().await;
    // The core is down: she edits one file and removes another, then leaves the team.
    m.put("notes/draft.md", b"v2, edited while down");
    m.remove("notes/gone.md");
    fake.remove_member(&team, &carla);
    let r = m.pass().await;
    assert_eq!(r.stopped, None, "{r:?}");
    let p = m.store.project(&m.project).unwrap();
    assert_eq!(p.home, Home::Machine, "left, then cleared: {p:?}");
    assert_eq!(p.stopped, None);
    assert_eq!(
        m.read("notes/draft.md").as_deref(),
        Some(&b"v2, edited while down"[..])
    );
    assert_eq!(m.read("shared.md"), None, "a clean copy goes");
    assert_eq!(
        m.read("personal/mine.md").as_deref(),
        Some(&b"carla's own"[..])
    );
}

#[tokio::test]
async fn a_plan_pulled_or_scanned_is_known_by_the_item_it_names() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass().await;
    // Saved by a session of Ana's in a cloud sandbox: this machine never saw that session.
    let cloud = "personal/plans/2026-12-13-42-add-csv-export.md";
    let header = "# Plan\n\nSession s_ab12cd, Claude Code. Item #42 \"Add CSV export\". \
                  Last changed 2026-12-13 15:02 UTC.\n\n1. Add the button.\n";
    let (status, _) = fake.save_project_file(&ana, &project, cloud, header.as_bytes(), 0);
    assert_eq!(status, 200);
    // A plan whose name says nothing, read by its header; a teammate's personal plan.
    let bob = fake.add_person("bob");
    fake.add_member(&team, &bob, rules::people::Role::Member);
    let bobs = "personal/plans/2026-12-13-42-add-csv-export-bob.md";
    fake.save_project_file(&bob, &project, bobs, header.as_bytes(), 0);
    m.put(
        "personal/plans/2026-12-13-s-ef34ab.md",
        b"# Plan\n\nSession s_ef34ab, Codex. Item #7 \"Other\". Last changed x UTC.\n",
    );
    let r = m.pass().await;
    assert_eq!(r.stopped, None, "{r:?}");
    assert_eq!(m.row(cloud).plan_item.as_deref(), Some("#42"));
    assert_eq!(
        m.row("personal/plans/2026-12-13-s-ef34ab.md")
            .plan_item
            .as_deref(),
        Some("#7")
    );
    assert!(
        m.store.file_at(&m.project.clone(), bobs).unwrap().is_none(),
        "another person's personal plan never reaches this machine"
    );
    assert_eq!(m.store.plans_to_read(&m.project.clone()).unwrap(), vec![]);
}

#[tokio::test]
async fn a_full_project_with_every_file_synced_drops_its_old_stop() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.put("notes.md", b"a note");
    assert_eq!(m.pass().await.sent, 1);

    // The refused write is gone. No new upload will arrive to lift the stop.
    let why = rules::Refusal::with_message(rules::Code::QuotaFull, "old limit");
    m.store.set_stopped(&m.project, Some(&why)).unwrap();
    let r = m.pass().await;
    assert_eq!((r.sent, r.stopped), (0, None));
    assert_eq!(m.store.project(&m.project).unwrap().stopped, None);
    assert_eq!(m.row("notes.md").sync, FileSync::Synced);
}

/// A project stopped `quota_full` still sends its deletes, at once and before any write: a
/// delete needs no room, and the server takes it. Its writes wait for the hourly try, and an
/// accepted delete doesn't end the stop.
#[tokio::test]
async fn a_project_stopped_full_still_sends_its_deletes_and_its_writes_wait() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.put("frames/1.png", b"frame one");
    m.put("frames/2.png", b"frame two");
    let r = m.pass().await;
    assert_eq!((r.sent, r.stopped.clone()), (2, None), "{r:?}");
    let quota_full = |m: &mut Machine| {
        m.store
            .project(&m.project)
            .unwrap()
            .stopped
            .and_then(|s| s.get("code").and_then(|c| c.as_str()).map(str::to_owned))
    };

    // The project fills up: the next write is refused and sending stops.
    fake.fill_project(&project, rules::project_file::MAX_PROJECT_BYTES);
    m.put("notes.md", b"a note");
    let r = m.pass().await;
    assert_eq!(r.sent, 0, "{r:?}");
    assert_eq!(quota_full(&mut m).as_deref(), Some("quota_full"));
    assert!(on_server(&fake, &project, "notes.md").is_none());
    // The first try after the stop: refused again. The next try is an hour away.
    let r = m.pass().await;
    assert_eq!(r.sent, 0, "{r:?}");
    assert_eq!(quota_full(&mut m).as_deref(), Some("quota_full"));

    // Within the hour: another write, and the person removes a frame. The delete goes; the
    // writes wait.
    m.put("more.md", b"more");
    m.remove("frames/1.png");
    let r = m.pass().await;
    assert_eq!(
        on_server(&fake, &project, "frames/1.png").unwrap().state,
        rules::project_file::FileState::Deleted,
        "the delete is sent while the project is stopped: {r:?}"
    );
    assert_eq!(r.sent, 1, "{r:?}");
    assert_eq!(r.left, 1, "the new write waits: {r:?}");
    assert!(on_server(&fake, &project, "more.md").is_none());
    assert_eq!(
        quota_full(&mut m).as_deref(),
        Some("quota_full"),
        "an accepted delete doesn't end the stop"
    );
    assert_eq!(m.row("frames/1.png").sync, FileSync::Synced);

    // Space is freed on the server meanwhile, and another frame is removed: the delete goes
    // at once again; the write still waits for the hour.
    fake.fill_project(&project, 0);
    m.remove("frames/2.png");
    let r = m.pass().await;
    assert_eq!((r.sent, r.left), (1, 1), "{r:?}");
    assert_eq!(
        on_server(&fake, &project, "frames/2.png").unwrap().state,
        rules::project_file::FileState::Deleted
    );
    assert!(on_server(&fake, &project, "more.md").is_none());
    assert_eq!(quota_full(&mut m).as_deref(), Some("quota_full"));
}

/// A write refused `quota_full` is not refused for good: the refusal was the project's full
/// storage. Once space is freed on the server, the next try sends it again and it is stored.
#[tokio::test]
async fn a_write_refused_for_a_full_project_is_sent_again_once_space_is_freed() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.put("frames/1.png", b"frame one");
    let r = m.pass().await;
    assert_eq!((r.sent, r.stopped.clone()), (1, None), "{r:?}");

    // The project fills up: the write is refused, and sending stops.
    fake.fill_project(&project, rules::project_file::MAX_PROJECT_BYTES);
    m.put("notes.md", b"a note");
    let r = m.pass().await;
    assert_eq!(r.sent, 0, "{r:?}");
    assert_eq!(m.row("notes.md").sync, FileSync::Refused);

    // Space is freed on the server. The first try after the stop sends the write again.
    fake.fill_project(&project, 0);
    let r = m.pass().await;
    let r2 = m.pass().await;
    assert!(
        on_server(&fake, &project, "notes.md").is_some(),
        "the write refused for a full project is sent again: {r:?} {r2:?}"
    );
    assert_eq!(m.row("notes.md").sync, FileSync::Synced);
    assert_eq!(m.store.project(&m.project).unwrap().stopped, None);
}

/// While the project is still full, a try refuses one write again and leaves the others
/// waiting: freeing nothing settles no more writes as refused.
#[tokio::test]
async fn a_try_on_a_full_project_refuses_one_write_and_the_rest_wait() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    fake.fill_project(&project, rules::project_file::MAX_PROJECT_BYTES);
    m.put("a.md", b"a");
    let r = m.pass().await;
    assert_eq!(r.sent, 0, "{r:?}");
    assert_eq!(m.row("a.md").sync, FileSync::Refused);
    m.put("b.md", b"b");
    // The first try after the stop.
    let r = m.pass().await;
    assert_eq!(r.sent, 0, "{r:?}");
    let now: Vec<FileSync> = ["a.md", "b.md"].iter().map(|p| m.row(p).sync).collect();
    assert_eq!(
        now.iter().filter(|s| **s == FileSync::Refused).count(),
        1,
        "one write refused at a time: {now:?}"
    );
    assert!(now.contains(&FileSync::Pending), "the other waits: {now:?}");
    assert!(
        m.store
            .project(&m.project)
            .unwrap()
            .stopped
            .is_some_and(|s| s["code"] == "quota_full")
    );
}

/// A file refused for anything but a full project stays refused when a full project's stop
/// ends: only `quota_full` refusals are sent again.
#[test]
fn ending_a_full_stop_sends_again_only_what_it_refused() {
    let root = std::env::temp_dir().join(format!("as-quota-{}", new_id()));
    std::fs::create_dir_all(&root).unwrap();
    let mut store = Store::open(&root.join("store.sqlite")).unwrap();
    let p = store.create_project(&new_id(), "shop", "shop").unwrap().id;
    let refuse = |store: &mut Store, path: &str, code: &str| {
        let f = store
            .record_change(
                &store::DiskChange {
                    project: p.clone(),
                    path: path.into(),
                    new_id: new_id(),
                    content: Some(store::DiskStat {
                        sha256: Some(sha256_hex(path.as_bytes())),
                        size: 1,
                        mtime_ns: 1,
                        executable: false,
                    }),
                    seen: None,
                    made_by: rules::project_file::VersionSource::Folder,
                    session: None,
                },
                rules::Millis(1),
            )
            .unwrap();
        let w = store.claim_write(&f.id, &new_id()).unwrap().unwrap();
        let body: api::ErrorBody = serde_json::from_value(serde_json::json!({
            "error": {"code": code, "message": "no"}
        }))
        .unwrap();
        store
            .settle_write(
                &w.write_id,
                rules::project_file::SyncMove::Refused,
                &store::WriteAnswer::Refused(body),
            )
            .unwrap();
        f.id
    };
    let full = refuse(&mut store, "full.md", "quota_full");
    let big = refuse(&mut store, "big.bin", "bad_input");
    let why = rules::Refusal::with_message(rules::Code::QuotaFull, "full");
    store.set_stopped(&p, Some(&why)).unwrap();

    assert_eq!(store.end_quota_stop(&p).unwrap(), 1);
    assert_eq!(store.file(&full).unwrap().sync, FileSync::Pending);
    assert_eq!(store.file(&full).unwrap().answer, None);
    assert_eq!(store.file(&big).unwrap().sync, FileSync::Refused);
    assert_eq!(store.project(&p).unwrap().stopped, None);
    // Again: nothing more moves.
    assert_eq!(store.end_quota_stop(&p).unwrap(), 0);

    // Another stop isn't ended by it.
    let other = rules::Refusal::with_message(rules::Code::LocalStore, "disk");
    store.set_stopped(&p, Some(&other)).unwrap();
    store.end_quota_stop(&p).unwrap();
    assert!(store.project(&p).unwrap().stopped.is_some());
    let _ = std::fs::remove_dir_all(&root);
}

/// The core stops in the middle of a pass, and takes the pass's own work with it. That says nothing
/// of the project: no reason is written down, and one from before stays until a pass is through.
#[test]
fn a_pass_that_the_cores_stop_cuts_short_leaves_no_reason() {
    let home = Temp::new();
    let folders = folders(&home.0);
    let mut store = open_store(&folders);
    let p = store.create_project(&new_id(), "shop", "shop").unwrap().id;
    let cut_short = || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let (begins, begun) = std::sync::mpsc::channel();
        let (goes_on, stopped) = std::sync::mpsc::channel::<()>();
        let (ends, ended) = std::sync::mpsc::channel();
        let (inside, folders, p) = (runtime.handle().clone(), folders.clone(), p.clone());
        runtime.spawn_blocking(move || {
            let mut store = open_store(&folders);
            let report = inside.block_on(async {
                begins.send(()).unwrap();
                stopped.recv().unwrap();
                pass(&mut store, &folders, &p, None, &options()).await
            });
            ends.send(report).unwrap();
        });
        begun.recv().unwrap();
        // From here on the runtime takes no work, and its threads finish what they are at.
        runtime.shutdown_background();
        goes_on.send(()).unwrap();
        ended.recv().unwrap()
    };
    let report = cut_short();
    assert_eq!((report.failed, report.stopped), (None, None));
    assert!(report.cut_short);
    assert_eq!(store.project(&p).unwrap().stopped, None);

    // As an older version wrote it down.
    let old = rules::Refusal::with_message(
        rules::Code::LocalStore,
        "The project folder couldn't be changed: task 85 was cancelled",
    );
    store.set_stopped(&p, Some(&old)).unwrap();
    cut_short();
    assert!(store.project(&p).unwrap().stopped.is_some());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(pass(&mut store, &folders, &p, None, &options()));
    assert_eq!(store.project(&p).unwrap().stopped, None);
}

/// One request through a core's socket that forwards to the team server, as the desktop app
/// asks it; the status and the body.
async fn through_socket(
    m: &Machine,
    name: &str,
    values: &[&str],
    body: serde_json::Value,
) -> (u16, serde_json::Value) {
    use local_core::socket::{Connection, serve};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let local = std::sync::Arc::new(local_core::stored::StoreLocal::new(
        Store::open(&m.folders.data().join(store::FILE_NAME)).unwrap(),
        || rules::Millis(1_800_000_000_000),
    ));
    local.keep_files_in(m.folders.clone());
    let routes = local_core::local_routes::LocalRoutes {
        setup: Err("no settings files in this test".into()),
        facts: local.clone(),
        now: || rules::Millis(1_800_000_000_000),
    };
    let (_events_tx, events) = tokio::sync::broadcast::channel(1);
    let (client, core_end) = tokio::io::duplex(1 << 20);
    tokio::spawn(serve(
        core_end,
        Connection {
            api: local,
            server: Some(m.server.clone()),
            source: None,
            events,
            now: || rules::Millis(1_800_000_000_000),
            poke: None,
            routes: Some(std::sync::Arc::new(routes)),
            files: None,
            me: None,
            works: Default::default(),
        },
    ));
    let (read, mut w) = tokio::io::split(client);
    let mut r = BufReader::new(read);
    let mut send = async |v: serde_json::Value| {
        let mut bytes = serde_json::to_vec(&v).unwrap();
        bytes.push(b'\n');
        w.write_all(&bytes).await.unwrap();
    };
    send(serde_json::json!({"client_version": api::Version::this(), "client": "app"})).await;
    let mut line = String::new();
    r.read_line(&mut line).await.unwrap();
    let route = api::routes::route(name).unwrap();
    send(serde_json::json!({
        "id": 1,
        "method": route.method,
        "path": api::routes::fill(route.path, values),
        "body": body,
    }))
    .await;
    loop {
        line.clear();
        r.read_line(&mut line).await.unwrap();
        let v: serde_json::Value = serde_json::from_str(&line).unwrap();
        if v["type"] == "answer" && v["id"] == 1 {
            return (v["status"].as_u64().unwrap() as u16, v["body"].clone());
        }
    }
}

/// Deleting a file permanently from the app goes to the team server through the core's socket,
/// and the core takes it in at once: the project's `quota_full` stop is over, the write it
/// refused waits to be sent again, and this machine forgets the file and its contents, so no
/// local history brings back what was deleted to free space.
#[tokio::test]
async fn a_file_deleted_permanently_from_the_app_ends_the_full_stop_and_is_forgotten_here() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.put("old.png", b"an old frame");
    m.pass().await;
    m.remove("old.png");
    let r = m.pass().await;
    assert_eq!(r.sent, 1, "{r:?}");
    let old = on_server(&fake, &project, "old.png").unwrap();
    assert_eq!(old.state, rules::project_file::FileState::Deleted);
    let blob = local_core::files::blobs::Blobs::new(&m.folders);
    let sha = sha256_hex(b"an old frame");
    assert!(blob.has(&sha), "the local history keeps the old content");

    fake.fill_project(&project, rules::project_file::MAX_PROJECT_BYTES);
    m.put("notes.md", b"a note");
    m.pass().await;
    assert_eq!(m.row("notes.md").sync, FileSync::Refused);

    // The person deletes old.png permanently in the app; the server frees the space.
    let id = m.row("old.png").id;
    fake.fill_project(&project, 0);
    let (status, body) = through_socket(
        &m,
        "project_file_purge",
        &[team.as_str(), project.as_str(), &id],
        serde_json::json!({"seen_version": 2}),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["freed_bytes"], 12, "{body}");

    assert_eq!(m.store.project(&m.project).unwrap().stopped, None);
    assert_eq!(m.row("notes.md").sync, FileSync::Pending);
    assert!(
        m.store.file_at(&m.project, "old.png").unwrap().is_none(),
        "the purged file is forgotten here"
    );
    assert!(!blob.has(&sha), "and so is its content");

    // The next pass sends the write that waited.
    let r = m.pass().await;
    assert_eq!(r.sent, 1, "{r:?}");
    assert!(on_server(&fake, &project, "notes.md").is_some());
}

/// Deleting a file's old versions, and emptying the deleted files, from the app: this machine
/// forgets what the server deleted for good and keeps what is still the file's.
#[tokio::test]
async fn old_versions_and_deleted_files_deleted_for_good_are_forgotten_here_too() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    let blob = local_core::files::blobs::Blobs::new(&m.folders);
    m.put("plan.md", b"one");
    m.pass().await;
    m.put("plan.md", b"two, longer");
    m.pass().await;
    m.put("gone.md", b"gone soon");
    m.pass().await;
    m.remove("gone.md");
    let r = m.pass().await;
    assert_eq!(r.stopped, None, "{r:?}");
    assert!(blob.has(&sha256_hex(b"one")));

    let plan = m.row("plan.md").id;
    let (status, body) = through_socket(
        &m,
        "project_file_purge_versions",
        &[team.as_str(), project.as_str(), &plan],
        serde_json::json!({"seen_version": 2}),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["freed_bytes"], 3, "{body}");
    assert!(
        !blob.has(&sha256_hex(b"one")),
        "the old content is forgotten"
    );
    assert!(blob.has(&sha256_hex(b"two, longer")), "the newest stays");
    let versions = m.store.versions(&plan).unwrap();
    assert!(
        versions
            .iter()
            .all(|v| v.sha256.as_deref() != Some(sha256_hex(b"one").as_str())),
        "{versions:?}"
    );
    assert_eq!(m.read("plan.md").as_deref(), Some(&b"two, longer"[..]));
    assert_eq!(m.row("plan.md").sync, FileSync::Synced);

    let seen = fake.project_files(&project).len() as i64 + 10;
    let (status, body) = through_socket(
        &m,
        "project_empty_deleted",
        &[team.as_str(), project.as_str()],
        serde_json::json!({"seen_seq": seen}),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["files"], 1, "{body}");
    assert!(m.store.file_at(&m.project, "gone.md").unwrap().is_none());
    assert!(!blob.has(&sha256_hex(b"gone soon")));
    assert!(m.store.file_at(&m.project, "plan.md").unwrap().is_some());
    // Nothing comes back with the next pass.
    let r = m.pass().await;
    assert_eq!((r.sent, r.stopped.clone()), (0, None), "{r:?}");
    assert!(m.read("gone.md").is_none());
}

#[tokio::test]
async fn a_web_project_appears_on_an_empty_machine_and_not_again_after_removal() {
    let fake = FakeServer::start().await;
    let ana = fake.add_person("ana");
    let team = fake.add_team(&ana);
    let token = fake.add_machine(&ana, &MachineId::new(new_id()), "anas-mac");
    let server = Server::new(
        http_client(&NetConfig::default()).unwrap(),
        &fake.url,
        Some(token),
    );
    let home = Temp::new();
    let folders = folders(&home.0);
    let mut store = open_store(&folders);
    let local = std::sync::Arc::new(local_core::stored::StoreLocal::new(
        open_store(&folders),
        local_core::daemon::system_now,
    ));
    let core = local_core::run::Core::new(
        local,
        Box::new(move || Ok(Some(server.clone()))),
        local_core::daemon::system_now,
    );
    let _ = core.files.set(local_core::run::FilesCtx::new(
        open_store(&folders),
        folders.clone(),
    ));
    let mut changed = core.files_changed.subscribe();
    core.files_round().await;
    let id = fake.add_project(&team, "shop");
    core.files_round().await;
    assert_eq!(changed.try_recv().unwrap(), id);
    let p = store.project(id.as_str()).unwrap();
    assert_eq!(p.team_id.as_deref(), Some(team.as_str()));
    assert!(folder_of(&folders, &p).join(".rondun-project").is_file());
    core.files_round().await;
    assert!(changed.try_recv().is_err());
    let before = fake.count("projects");
    fake.save_project_file(&ana, &id, "notes.md", b"from web", 0);
    core.files_round().await;
    assert_eq!(fake.count("projects"), before + 1);
    assert_eq!(
        std::fs::read(folder_of(&folders, &p).join("notes.md")).unwrap(),
        b"from web"
    );
    store.delete_project(id.as_str()).unwrap();
    core.files_round().await;
    assert!(store.projects().unwrap().is_empty());
}

/// A machine that keeps the team's project `shop` with two files, and a project of its own
/// with `mine.md`, whose repository's project is `shop` on the server. The own one is shared,
/// and not joined yet.
async fn about_to_join(fake: &FakeServer) -> (Machine, String, store::ProjectRow) {
    let (m, repo, own) = about_to_join_with(fake, 0, true).await;
    (m, repo, own)
}

/// The same, with `more` other files in the team's project, and `mine.md` in the own one or
/// nothing but its marker.
async fn about_to_join_with(
    fake: &FakeServer,
    more: usize,
    mine: bool,
) -> (Machine, String, store::ProjectRow) {
    let (ana, team, shop) = team(fake).await;
    fake.save_project_file(&ana, &shop, "notes/a.md", b"a", 0);
    fake.save_project_file(&ana, &shop, "notes/b.md", b"b", 0);
    for n in 0..more {
        fake.save_project_file(&ana, &shop, &format!("more/{n}.md"), b"more", 0);
    }
    let server_repo = fake.add_repository(&team, "shop-web");
    fake.set_repository_project(&server_repo, &shop);
    let mut m = Machine::of(fake, &ana, &team, &shop).await;
    m.pass().await;
    assert_eq!(m.read("notes/a.md").as_deref(), Some(&b"a"[..]));
    let repo = joined_repository(&mut m, &team, &server_repo);
    let own = m.store.create_project(&new_id(), "web", "web").unwrap();
    m.store
        .set_repository_project(&repo, &own.id, Some(shop.as_str()))
        .unwrap();
    m.pass_of(&own.id).await;
    let at = folder_of(&m.folders, &own).join("mine.md");
    if mine {
        std::fs::write(&at, b"mine").unwrap();
        settle(&at);
    }
    m.pass_of(&own.id).await;
    assert!(at.with_file_name(".rondun-project").is_file());
    local_core::files::views::share(
        &mut m.store,
        &m.folders,
        &own.id,
        &api::project::ProjectShare { team },
        rules::actions::Surface::App,
    )
    .unwrap();
    // Files the team's pass just wrote count as old ones, as on a real machine.
    let shop = m.project.clone();
    for f in m.store.files(&shop).unwrap() {
        settle(&m.folder().join(&f.path));
    }
    (m, repo, own)
}

/// The team's files and the one that joined are in the team's folder and on the server, and no
/// delete was ever sent.
async fn all_is_there(fake: &FakeServer, m: &mut Machine, own: &store::ProjectRow) {
    let shop = ProjectId::new(&m.project);
    for _ in 0..2 {
        let r = m.pass().await;
        assert_eq!(r.stopped, None, "{r:?}");
    }
    assert_eq!(fake.surfaces("project_file_delete").len(), 0);
    for (path, bytes) in [
        ("notes/a.md", "a"),
        ("notes/b.md", "b"),
        ("mine.md", "mine"),
    ] {
        assert_eq!(m.read(path).as_deref(), Some(bytes.as_bytes()), "{path}");
        let there = on_server(fake, &shop, path).and_then(|f| f.content);
        assert_eq!(there.as_deref(), Some(bytes.as_bytes()), "{path}");
    }
    assert!(!folder_of(&m.folders, own).exists(), "nothing left behind");
}

/// A project shared from this machine joins a team project this machine already keeps, in a
/// folder of its own. Before, the pass went on with the team's project in the folder of the
/// project that joined: the team's files were not there, and were deleted on the server. The
/// next pass then deleted the file that had joined, which was not in the team's folder.
#[tokio::test]
async fn a_project_that_joins_one_already_kept_here_deletes_nothing() {
    let fake = FakeServer::start().await;
    let (mut m, repo, own) = about_to_join(&fake).await;
    let r = m.pass_of(&own.id).await;
    assert_eq!(fake.surfaces("project_file_delete").len(), 0, "{r:?}");
    assert_eq!(m.store.project_of(&repo).unwrap().unwrap().id, m.project);
    assert!(m.store.project(&own.id).is_err(), "it is one project now");
    all_is_there(&fake, &mut m, &own).await;
}

/// A project with a marker and no files joins: nothing is deleted, and its folder goes. One that
/// holds something a project never tracks stays, without a marker.
#[tokio::test]
async fn a_project_without_files_joins_and_leaves_no_folder() {
    for left in [false, true] {
        let fake = FakeServer::start().await;
        let (mut m, repo, own) = about_to_join_with(&fake, 0, false).await;
        let old = folder_of(&m.folders, &own);
        if left {
            std::fs::create_dir(old.join("node_modules")).unwrap();
            std::fs::write(old.join("node_modules/a.js"), "a").unwrap();
        }
        let r = m.pass_of(&own.id).await;
        assert_eq!(r.stopped, None, "{r:?}");
        assert_eq!(m.store.project_of(&repo).unwrap().unwrap().id, m.project);
        assert_eq!(
            old.exists(),
            left,
            "gone when nothing but the marker was in it"
        );
        assert!(!old.join(".rondun-project").exists());
        for _ in 0..2 {
            let r = m.pass().await;
            assert_eq!(r.stopped, None, "{r:?}");
        }
        assert_eq!(fake.surfaces("project_file_delete").len(), 0);
        for path in ["notes/a.md", "notes/b.md"] {
            assert!(m.read(path).is_some(), "{path}");
            let there = on_server(&fake, &ProjectId::new(&m.project), path);
            assert!(there.and_then(|f| f.content).is_some(), "{path}");
        }
    }
}

/// With 10 files or more in the team's project, the pass used to stop there and ask the person
/// whether so many files are really gone. None is: the join goes through without a question.
#[tokio::test]
async fn a_join_into_a_project_with_many_files_asks_nothing() {
    for mine in [true, false] {
        let fake = FakeServer::start().await;
        let (mut m, _, own) = about_to_join_with(&fake, 12, mine).await;
        let r = m.pass_of(&own.id).await;
        assert_eq!(r.stopped, None, "{r:?}");
        for _ in 0..2 {
            let r = m.pass().await;
            assert_eq!(r.stopped, None, "{r:?}");
        }
        let shop = m.store.project(&m.project).unwrap();
        assert_eq!(shop.folder_state, rules::project::FolderState::Ok);
        assert_eq!(fake.surfaces("project_file_delete").len(), 0);
        for n in 0..12 {
            assert!(m.read(&format!("more/{n}.md")).is_some(), "{n}");
        }
        assert_eq!(m.read("mine.md").is_some(), mine);
        assert!(!folder_of(&m.folders, &own).exists());
    }
}

/// The core stops after the rows moved to the team's project and before the files did: the
/// team project's next pass brings them, before it looks for them.
#[tokio::test]
async fn a_join_cut_short_before_the_files_moved_is_finished_by_the_next_pass() {
    let fake = FakeServer::start().await;
    let (mut m, _, own) = about_to_join(&fake).await;
    let old = folder_of(&m.folders, &own);
    into_the_teams(&m, &own);
    // Until the rows have moved the folder is still the joining project's: nothing goes.
    m.pass().await;
    assert!(old.join("mine.md").is_file());
    rows_move(&mut m, &own).await;
    all_is_there(&fake, &mut m, &own).await;
}

/// The first step of a join of `own` into the team's project: its folder says where its files go.
fn into_the_teams(m: &Machine, own: &store::ProjectRow) {
    std::fs::write(
        folder_of(&m.folders, own).join(".rondun-project"),
        format!(
            r#"{{"project":"{}","name":"web","into":"{}"}}"#,
            own.id, m.project
        ),
    )
    .unwrap();
}

/// The next step: the rows of `own` are the team project's. Its files are still where they were.
async fn rows_move(m: &mut Machine, own: &store::ProjectRow) {
    let shop = m.store.project(&m.project).unwrap();
    let team = shop.team_id.clone().unwrap();
    let answer = api::project::RepositoryProject {
        project: view_of(&m.server, &team, &shop.id).await,
        shortcuts: Vec::new(),
        attached_now: false,
    };
    m.store.project_joined(&own.id, &answer).unwrap();
}

/// Writes a file of `own` in its folder, as [`Machine::put`] does in the team project's.
fn put_in(m: &Machine, own: &store::ProjectRow, path: &str, bytes: &[u8]) {
    let at = folder_of(&m.folders, own).join(path);
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::write(&at, bytes).unwrap();
    settle(&at);
}

/// One pass of the project that joins: the join waits, with `why`, and nothing has moved.
async fn the_join_waits(m: &mut Machine, own: &store::ProjectRow, why: &str) {
    let r = m.pass_of(&own.id).await;
    let said = r.stopped.expect("the join waits").message;
    assert!(said.contains(why), "{said}");
    assert_eq!(m.store.project(&own.id).unwrap().home, Home::Joining);
    let old = folder_of(&m.folders, own);
    assert_eq!(std::fs::read(old.join("mine.md")).unwrap(), b"mine");
}

/// A file or a link is where a folder of the joining project has to be. Before, the rows moved,
/// the file couldn't follow and the team's project stopped for good; through a link the file left
/// the project, and could end in a repository.
#[tokio::test]
async fn a_join_waits_while_a_file_or_a_link_is_in_its_way() {
    for link in [false, true] {
        if link && platform::Os::current() == platform::Os::Windows {
            continue;
        }
        let fake = FakeServer::start().await;
        let (mut m, _, own) = about_to_join(&fake).await;
        put_in(&m, &own, "docs/x.md", b"x");
        let outside = Temp::new();
        let in_the_way = m.folder().join("docs");
        match link {
            true => platform::make_link(&outside.0, &in_the_way).unwrap(),
            false => m.put("docs", b"a file"),
        }
        the_join_waits(&mut m, &own, "docs").await;
        assert_eq!(std::fs::read_dir(&outside.0).unwrap().count(), 0);
        // The person takes it away.
        std::fs::remove_file(&in_the_way).unwrap();
        m.pass_of(&own.id).await;
        all_is_there(&fake, &mut m, &own).await;
        assert_eq!(m.read("docs/x.md").as_deref(), Some(&b"x"[..]), "{link}");
    }
}

/// A folder nobody may write in: said before anything moves.
#[tokio::test]
async fn a_join_waits_while_a_folder_cannot_be_written() {
    if platform::Os::current() == platform::Os::Windows {
        return; // A read-only folder takes files there.
    }
    for of_the_team in [true, false] {
        let fake = FakeServer::start().await;
        let (mut m, _, own) = about_to_join(&fake).await;
        put_in(&m, &own, "notes/c.md", b"c");
        let closed = match of_the_team {
            true => m.folder().join("notes"),
            false => folder_of(&m.folders, &own).join("notes"),
        };
        let open = std::fs::metadata(&closed).unwrap().permissions();
        let mut shut = open.clone();
        shut.set_readonly(true);
        std::fs::set_permissions(&closed, shut).unwrap();
        if std::fs::write(closed.join("root"), b"").is_ok() {
            return; // Root writes everywhere.
        }
        the_join_waits(&mut m, &own, "notes").await;
        std::fs::set_permissions(&closed, open).unwrap();
        m.pass_of(&own.id).await;
        all_is_there(&fake, &mut m, &own).await;
        assert_eq!(m.read("notes/c.md").as_deref(), Some(&b"c"[..]));
    }
}

/// Both projects have a file at one path, and the store knows both. Before, the person could move
/// the one of the joining project as they were told, and heard the same again at every pass. The
/// same content twice is no clash at all.
#[tokio::test]
async fn two_files_at_one_path_can_be_solved_in_the_joining_folder() {
    let fake = FakeServer::start().await;
    let (mut m, _, own) = about_to_join(&fake).await;
    m.put("clash.md", b"the team's");
    m.put("same.md", b"same");
    m.pass().await;
    put_in(&m, &own, "clash.md", b"my own");
    put_in(&m, &own, "same.md", b"same");
    the_join_waits(&mut m, &own, "clash.md").await;
    let r = m.pass().await;
    assert_eq!(r.stopped, None, "the team's project goes on: {r:?}");
    let old = folder_of(&m.folders, &own);
    std::fs::rename(old.join("clash.md"), old.join("my-clash.md")).unwrap();
    m.pass_of(&own.id).await;
    assert!(m.store.project(&own.id).is_err(), "it is one project now");
    all_is_there(&fake, &mut m, &own).await;
    for (path, bytes) in [
        ("clash.md", "the team's"),
        ("my-clash.md", "my own"),
        ("same.md", "same"),
    ] {
        assert_eq!(m.read(path).as_deref(), Some(bytes.as_bytes()), "{path}");
        let there = on_server(&fake, &ProjectId::new(&m.project), path);
        let there = there.and_then(|f| f.content);
        assert_eq!(there.as_deref(), Some(bytes.as_bytes()), "{path}");
    }
}

/// The folder of one of the two projects is gone. Before, the join said that a person has to
/// decide, and nothing to decide was shown anywhere.
#[tokio::test]
async fn a_join_with_a_folder_gone_asks_what_to_do() {
    use api::project::FolderDecision;
    use rules::project::FolderChoice;
    for the_teams in [false, true] {
        let fake = FakeServer::start().await;
        let (mut m, _, own) = about_to_join(&fake).await;
        let id = match the_teams {
            true => m.project.clone(),
            false => own.id.clone(),
        };
        let gone = m.store.project(&id).unwrap();
        std::fs::remove_dir_all(folder_of(&m.folders, &gone)).unwrap();
        let r = m.pass_of(&own.id).await;
        assert!(r.stopped.is_some());
        assert_eq!(m.store.project(&own.id).unwrap().home, Home::Joining);
        let seen = m.store.project(&id).unwrap().folder_state;
        assert_eq!(seen, FolderState::Missing, "{the_teams}");
        local_core::files::views::folder_decision(
            &mut m.store,
            &m.folders,
            &id,
            &FolderDecision {
                decision: api::Word(FolderChoice::PutBack),
                seen: api::Word(seen),
            },
            rules::actions::Surface::App,
            local_core::daemon::system_now(),
        )
        .unwrap();
        m.pass_of(&own.id).await;
        all_is_there(&fake, &mut m, &own).await;
    }
}

/// The rows have moved, and then one of the files can't follow. Its project goes on with all the
/// others and says which one it is; the file is never taken for deleted, and follows when it can.
#[tokio::test]
async fn a_file_that_cannot_follow_does_not_stop_the_teams_project() {
    if platform::Os::current() == platform::Os::Windows {
        return; // Making a link needs a right there.
    }
    let fake = FakeServer::start().await;
    let (mut m, _, own) = about_to_join(&fake).await;
    put_in(&m, &own, "docs/x.md", b"x");
    let old = folder_of(&m.folders, &own);
    // The store knows it, as after the scan before a join.
    let offline = PassOptions {
        push: false,
        ..options()
    };
    let r = pass(&mut m.store, &m.folders, &own.id, None, &offline).await;
    assert_eq!(r.stopped, None, "{r:?}");
    into_the_teams(&m, &own);
    rows_move(&mut m, &own).await;
    let outside = Temp::new();
    let in_the_way = m.folder().join("docs");
    platform::make_link(&outside.0, &in_the_way).unwrap();
    let shop = ProjectId::new(&m.project);
    for _ in 0..2 {
        let r = m.pass().await;
        let failed = r.failed.expect("the person hears of it");
        assert_eq!(failed.path.as_deref(), Some("docs/x.md"), "{failed:?}");
        assert!(old.join("docs/x.md").is_file());
        assert!(m.row("docs/x.md").on_disk);
    }
    assert_eq!(m.read("mine.md").as_deref(), Some(&b"mine"[..]));
    let there = on_server(&fake, &shop, "mine.md").and_then(|f| f.content);
    assert_eq!(there.as_deref(), Some(&b"mine"[..]));
    std::fs::remove_file(&in_the_way).unwrap();
    all_is_there(&fake, &mut m, &own).await;
    assert_eq!(m.read("docs/x.md").as_deref(), Some(&b"x"[..]));
}

/// A join was cut short, and a new project has the name of the one that joined. Before, it got the
/// old folder with the files still in it, and sent them to its own team.
#[tokio::test]
async fn files_on_their_way_to_the_teams_project_go_to_no_other() {
    let fake = FakeServer::start().await;
    let (mut m, _, own) = about_to_join(&fake).await;
    into_the_teams(&m, &own);
    rows_move(&mut m, &own).await;
    let old = folder_of(&m.folders, &own);
    let other = m
        .store
        .ensure_repository(
            &store::RepositorySpec {
                root_key: "path:/work/web".into(),
                name: "web".into(),
            },
            rules::Millis(1),
        )
        .unwrap();
    let web = local_core::files::project_of_repository(
        &mut m.store,
        &m.folders,
        &other.id,
        rules::Millis(1),
    )
    .unwrap();
    m.pass_of(&web.id).await;
    assert_ne!(folder_of(&m.folders, &web), old);
    // One that has the folder all the same doesn't take what is in it, and deleting it neither.
    let taker = m.store.create_project(&new_id(), "taker", "web").unwrap();
    let r = m.pass_of(&taker.id).await;
    assert!(r.stopped.is_some());
    assert!(m.store.files(&taker.id).unwrap().is_empty());
    local_core::files::views::delete_project(
        &mut m.store,
        &m.folders,
        &taker.id,
        rules::actions::Surface::App,
    )
    .unwrap();
    assert!(old.join("mine.md").is_file());
    all_is_there(&fake, &mut m, &own).await;
}

/// The team's project isn't followed on this machine. Once another project has joined it, it is:
/// before, the files that joined were never sent. What the person took out of its folder while it
/// wasn't followed is no delete for the team.
#[tokio::test]
async fn a_join_into_a_project_not_followed_follows_it_and_deletes_nothing() {
    let fake = FakeServer::start().await;
    let (mut m, _, own) = about_to_join(&fake).await;
    local_core::files::views::follow(
        &mut m.store,
        &m.folders,
        &m.project,
        &api::project::FollowSet {
            follow: api::Word(rules::project::Follow::Off),
        },
        rules::actions::Surface::App,
    )
    .unwrap();
    m.remove("notes/a.md");
    m.pass_of(&own.id).await;
    let shop = m.store.project(&m.project).unwrap();
    assert_eq!(shop.follow, rules::project::Follow::On);
    all_is_there(&fake, &mut m, &own).await;
}

/// A write, a delete, a put or a copy for a project that joins another one just then: it waits for
/// the project's lock, and must not go on with the folder the project had before. It made that
/// folder again, for a project that is gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_waited_for_a_join_does_not_make_the_old_folder_again() {
    use local_core::files::{local, mirror, put};
    type Late = Box<dyn FnOnce(&mut Store, &platform::Folders, &str) -> bool + Send>;
    let now = rules::Millis(1);
    for what in ["write", "delete", "put", "hook", "core"] {
        let fake = FakeServer::start().await;
        let (mut m, repo, own) = about_to_join(&fake).await;
        let clone = Temp::new();
        let git = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&clone.0)
            .status();
        assert!(git.unwrap().success());
        let checkout = clone.0.clone();
        if what == "core" {
            // It copies for the checkouts it knows of.
            let at = checkout.to_string_lossy();
            m.store.record_checkout(&repo, &at, now).unwrap();
        }
        let from = checkout.join("from.md");
        std::fs::write(&from, b"new").unwrap();
        let mine = m.store.file_at(&own.id, "mine.md").unwrap().unwrap();
        let act: Late = match what {
            "write" => Box::new(move |s, f, p| {
                let by = rules::project_file::VersionSource::Tool;
                local::write_text(s, f, p, "new.md", "new", None, by, None, now).is_err()
            }),
            "delete" => Box::new(move |s, f, p| {
                local::delete_files(s, f, p, &[(mine.id, mine.disk_sha256)], now).is_err()
            }),
            "put" => Box::new(move |s, f, p| {
                let body = api::project_media::LocalFilePut {
                    from: from.to_string_lossy().into_owned(),
                    path: "new.md".into(),
                    seen: None,
                };
                let by = rules::project_file::VersionSource::Folder;
                put::put(s, f, p, &body, by, now).is_err()
            }),
            // The repository is in the team's project by then: its files come.
            "hook" => Box::new(move |s, f, _| {
                mirror::sync_checkout_for_repository(s, f, &repo, &checkout, now)
                    .is_some_and(|copy| copy.project_dir.join("mine.md").is_file())
            }),
            _ => Box::new(move |s, f, p| mirror::sync_project_mirrors(s, f, p).is_err()),
        };
        let locks = m.folders.locks();
        std::fs::create_dir_all(&locks).unwrap();
        let of_own = locks.join(format!("files-{}.lock", own.id));
        let joins = platform::FileLock::acquire(&of_own, Duration::from_secs(5)).unwrap();
        let (folders, id) = (m.folders.clone(), own.id.clone());
        let late = std::thread::spawn(move || act(&mut open_store(&folders), &folders, &id));
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!late.is_finished(), "{what} waits for the join");
        let old = folder_of(&m.folders, &own);
        rows_move(&mut m, &own).await;
        std::fs::rename(old.join("mine.md"), m.folder().join("mine.md")).unwrap();
        std::fs::remove_dir_all(&old).unwrap();
        drop(joins);
        assert!(
            late.join().unwrap(),
            "{what} hears that the project is gone"
        );
        assert!(!old.exists(), "{what} made the old folder again");
        all_is_there(&fake, &mut m, &own).await;
    }
}

/// Two different files with one path: the join waits, says which, and moves nothing.
#[tokio::test]
async fn a_join_with_two_files_at_one_path_moves_nothing() {
    let fake = FakeServer::start().await;
    let (mut m, _, own) = about_to_join(&fake).await;
    // Not scanned yet: the store doesn't know of it.
    m.put("mine.md", b"the team's");
    let r = m.pass_of(&own.id).await;
    let why = r.stopped.expect("the join waits");
    assert!(why.message.contains("mine.md"), "{why:?}");
    assert_eq!(m.store.project(&own.id).unwrap().home, Home::Joining);
    let old = folder_of(&m.folders, &own);
    assert_eq!(std::fs::read(old.join("mine.md")).unwrap(), b"mine");
    assert_eq!(m.read("mine.md").as_deref(), Some(&b"the team's"[..]));
    // The person moves it: the join goes through.
    m.remove("mine.md");
    m.pass_of(&own.id).await;
    all_is_there(&fake, &mut m, &own).await;
}

/// The server names a project this machine doesn't keep yet: the joining project takes its id
/// and keeps its folder, and the next pass sends its files.
#[tokio::test]
async fn a_project_that_takes_the_teams_id_keeps_its_files() {
    let fake = FakeServer::start().await;
    let (mut m, _, own) = about_to_join(&fake).await;
    let shop = ProjectId::new(&m.project);
    m.store.delete_project(shop.as_str()).unwrap();
    m.pass_of(&own.id).await;
    let now = m.store.project(shop.as_str()).unwrap();
    assert_eq!((now.home, &now.folder), (Home::Team, &own.folder));
    for _ in 0..2 {
        let r = m.pass().await;
        assert_eq!(r.stopped, None, "{r:?}");
    }
    assert_eq!(fake.surfaces("project_file_delete").len(), 0);
    let there = on_server(&fake, &shop, "mine.md").and_then(|f| f.content);
    assert_eq!(there.as_deref(), Some(&b"mine"[..]));
    assert_eq!(m.read("notes/a.md").as_deref(), Some(&b"a"[..]));
}

/// The team's project `id`, as the server lists it.
async fn view_of(server: &Server, team: &str, id: &str) -> api::project::ProjectView {
    let reply = server
        .route::<(), One<Projects>>("projects", &[team], None, None)
        .await;
    let Reply::Done { answer, .. } = reply else {
        panic!("the team's projects are listed");
    };
    let found = answer
        .view
        .projects
        .into_iter()
        .find(|p| p.id.as_str() == id);
    found.expect("the project is listed")
}
