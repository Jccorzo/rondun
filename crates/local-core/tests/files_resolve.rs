//! A person's answer to the two versions of a file, against the test team server: what each
//! answer does on the server, in the folder and in the store, and that a refusal or a server
//! that doesn't answer changes nothing here.

use api::project::{LocalFileResolve, LocalFileView, Projects};
use api::requests::One;
use api::{ErrorBody, MachineId, ProjectId, TeamId, Word};
use local_core::config::{NotRead, SignIn};
use local_core::files::resolve::{Answered, resolve};
use local_core::files::{PassOptions, folder_of, pass};
use local_core::local::Surface;
use local_core::net::{NetConfig, Reply, Server, http_client};
use local_core::stored::StoreLocal;
use rules::project_file::{CopyAnswer, FileState, FileSync};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};
use store::Store;
use testkit::server::{FakeServer, TestPerson, new_id};

struct Temp(PathBuf);

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Ana's machine: its folders, its store (one connection for passes, one shared as the core's),
/// signed in to the test server.
struct Machine {
    _home: Temp,
    folders: platform::Folders,
    store: Store,
    local: StoreLocal,
    server: Server,
    project: String,
}

fn settle(at: &Path) {
    let f = std::fs::File::options().write(true).open(at).unwrap();
    f.set_modified(SystemTime::now() - Duration::from_secs(10))
        .unwrap();
}

impl Machine {
    async fn of(
        fake: &FakeServer,
        person: &TestPerson,
        team: &TeamId,
        project: &ProjectId,
    ) -> Self {
        let root = std::env::temp_dir().join(format!("as-files-resolve-{}", new_id()));
        std::fs::create_dir_all(&root).unwrap();
        let vars = platform::Vars {
            rondun_home: Some(root.clone()),
            user_id: Some("test".into()),
            ..platform::Vars::default()
        };
        let folders = platform::Folders::resolve(platform::Os::current(), &vars).unwrap();
        std::fs::create_dir_all(folders.data()).unwrap();
        let path = folders.data().join(store::FILE_NAME);
        let mut store = Store::open(&path).unwrap();
        let local = StoreLocal::new(Store::open(&path).unwrap(), local_core::daemon::system_now);
        local.keep_files_in(folders.clone());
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
            .unwrap();
        let p = store.seen_project(&view, &|_: &str| false).unwrap();
        Machine {
            _home: Temp(root),
            folders,
            store,
            local,
            server,
            project: p.id,
        }
    }

    fn folder(&mut self) -> PathBuf {
        let p = self.store.project(&self.project).unwrap();
        folder_of(&self.folders, &p)
    }

    fn put(&mut self, path: &str, bytes: &[u8]) {
        let at = self.folder().join(path);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(&at, bytes).unwrap();
        settle(&at);
    }

    fn read(&mut self, path: &str) -> Option<Vec<u8>> {
        std::fs::read(self.folder().join(path)).ok()
    }

    async fn pass(&mut self) -> local_core::files::PassReport {
        let project = self.project.clone();
        pass(
            &mut self.store,
            &self.folders,
            &project,
            Some(&self.server),
            &PassOptions::core(Duration::from_secs(30)),
        )
        .await
    }

    fn row(&mut self, path: &str) -> store::FileRow {
        self.store
            .file_at(&self.project, path)
            .unwrap()
            .unwrap_or_else(|| panic!("a row for {path}"))
    }

    fn copy_row(&mut self) -> store::FileRow {
        self.store
            .files(&self.project)
            .unwrap()
            .into_iter()
            .find(|f| f.conflict_of.is_some())
            .expect("a conflict copy")
    }

    fn view(&mut self, id: &str) -> LocalFileView {
        let row = self.store.file(id).unwrap();
        let blobs = local_core::files::blobs::Blobs::new(&self.folders);
        local_core::files::views::file_view(&mut self.store, &blobs, &row)
    }

    /// The answer, given as the app gives it: on a thread of its own, as the socket does.
    async fn answer(&self, copy: &str, answer: CopyAnswer, online: bool) -> Answered {
        let sign_in = if online {
            SignIn::In(self.server.clone())
        } else {
            SignIn::Out
        };
        self.answer_as(copy, answer, sign_in).await
    }

    async fn answer_as(&self, copy: &str, answer: CopyAnswer, sign_in: SignIn) -> Answered {
        let (local, folders, project, copy) = (
            self.local.clone(),
            self.folders.clone(),
            self.project.clone(),
            copy.to_owned(),
        );
        tokio::task::spawn_blocking(move || {
            resolve(
                &local,
                &folders,
                &sign_in,
                &project,
                &copy,
                &LocalFileResolve {
                    answer: Word(answer),
                },
                Surface::App,
            )
        })
        .await
        .unwrap()
    }
}

/// Ana's machine with `a.md`, where her save met bob's: bob's is the file, hers the copy.
async fn two_versions() -> (FakeServer, TestPerson, ProjectId, Machine) {
    let fake = FakeServer::start().await;
    let ana = fake.add_person("ana");
    let team = fake.add_team(&ana);
    let project = fake.add_project(&team, "shop");
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.put("a.md", b"one");
    m.pass().await;
    let bob = fake.add_person("bob");
    fake.add_member(&team, &bob, rules::people::Role::Member);
    fake.save_project_file(&bob, &project, "a.md", b"bob's", 1);
    m.put("a.md", b"ana's");
    let r = m.pass().await;
    assert_eq!(r.conflicts, 1, "{r:?}");
    (fake, bob, project, m)
}

fn on_server(fake: &FakeServer, project: &ProjectId, id: &str) -> testkit::server::ServerFile {
    fake.project_files(project)
        .into_iter()
        .find(|f| f.id.as_str() == id)
        .expect("on the server")
}

fn file(a: Answered) -> LocalFileView {
    match a {
        Answered::File(v) => v,
        Answered::Refused(status, body) => panic!("refused {status}: {body:?}"),
    }
}

fn refused(a: Answered) -> (u16, ErrorBody) {
    match a {
        Answered::Refused(status, body) => (status, body),
        Answered::File(v) => panic!("answered {v:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_copy_this_machine_made_says_mine_and_theirs() {
    let (_fake, _bob, _project, mut m) = two_versions().await;
    let copy = m.copy_row();
    let view = m.view(&copy.id).copy.expect("the copy's answers");
    assert!(view.made_here);
    assert_eq!(view.original.as_str(), m.row("a.md").id);
    let offered: Vec<_> = view
        .answers
        .iter()
        .map(|a| (a.answer.known().unwrap(), a.allowed))
        .collect();
    assert_eq!(
        offered,
        [
            (CopyAnswer::UseCopy, true),
            (CopyAnswer::KeepFile, true),
            (CopyAnswer::KeepBoth, true)
        ]
    );
    // The file itself is no copy.
    let original = m.row("a.md").id;
    assert!(m.view(&original).copy.is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn keep_mine_puts_the_copy_in_the_file_and_removes_the_copy() {
    let (fake, _bob, project, mut m) = two_versions().await;
    let copy = m.copy_row();
    let original = m.row("a.md");
    let shown = file(m.answer(&copy.id, CopyAnswer::UseCopy, true).await);
    assert_eq!(shown.id.as_str(), original.id);
    assert!(shown.copy.is_none());
    // On the server: the file has ana's words, one version on; the copy is deleted.
    let f = on_server(&fake, &project, &original.id);
    assert_eq!((f.version, f.content.as_deref()), (3, Some(&b"ana's"[..])));
    let c = on_server(&fake, &project, &copy.id);
    assert_eq!(c.state, FileState::Deleted);
    // Here: the same.
    assert_eq!(m.read("a.md").as_deref(), Some(&b"ana's"[..]));
    assert_eq!(m.read(&copy.path), None);
    let row = m.row("a.md");
    assert_eq!((row.sync, row.base_version), (FileSync::Synced, 3));
    let c = m.store.file(&copy.id).unwrap();
    assert!(c.head_deleted && !c.on_disk);
    assert!(
        m.view(&copy.id).copy.is_none(),
        "the copy is no longer open"
    );
    // The next pass has nothing to do.
    let r = m.pass().await;
    assert_eq!((r.sent, r.fetched, r.conflicts), (0, 0, 0), "{r:?}");
}

/// She saves the file right when her answer puts the copy's words in it: that stays. In five tries
/// at least one save comes between the look at the file and the moment it is written over.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[cfg_attr(
    windows,
    ignore = "a disk there doesn't swap two files: PF57 in open-questions.md"
)]
async fn a_save_while_the_answer_is_put_in_place_is_kept() {
    for _ in 0..5 {
        let (_fake, _bob, _project, mut m) = two_versions().await;
        let copy = m.copy_row();
        let folder = m.folder();
        let answered = Arc::new(AtomicBool::new(false));
        let over = answered.clone();
        let saver = std::thread::spawn(move || {
            // Its new file lies beside it right before it takes the place.
            let beside = |name: String| name.starts_with(".a.md.") && name.ends_with(".tmp");
            while !over.load(Ordering::Relaxed) {
                let mut names = std::fs::read_dir(&folder).unwrap().flatten();
                if names.any(|e| beside(e.file_name().to_string_lossy().into_owned())) {
                    std::fs::write(folder.join("a.new"), "ana's last").unwrap();
                    std::fs::rename(folder.join("a.new"), folder.join("a.md")).unwrap();
                    return true;
                }
            }
            false
        });
        file(m.answer(&copy.id, CopyAnswer::UseCopy, true).await);
        answered.store(true, Ordering::Relaxed);
        if saver.join().unwrap() {
            assert_eq!(m.read("a.md").as_deref(), Some(&b"ana's last"[..]));
        }
    }
}

/// She saves it right after the copy's words are in it, before the answer noted its size and date.
/// The next pass that only looks at those sends it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_save_right_after_the_answer_is_in_place_is_sent_at_once() {
    let mut all = Vec::new();
    for _ in 0..8 {
        let (fake, _bob, project, mut m) = two_versions().await;
        let copy = m.copy_row();
        let folder = m.folder();
        let saver = std::thread::spawn(move || {
            let at = folder.join("a.md");
            let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
            let new = folder.join("a.new");
            std::fs::write(&new, "ana's last").unwrap();
            while !std::fs::read(&at).is_ok_and(|text| text == b"ana's") {
                assert!(std::time::Instant::now() < end);
            }
            // On Windows it waits for whoever has the file open.
            while std::fs::rename(&new, &at).is_err() {
                assert!(std::time::Instant::now() < end);
            }
        });
        file(m.answer(&copy.id, CopyAnswer::UseCopy, true).await);
        saver.join().unwrap();
        all.push((fake, project, m));
    }
    // Its date stays as it is: only its age lets the next pass take it.
    tokio::time::sleep(std::time::Duration::from_millis(2100)).await;
    for (n, (fake, project, m)) in all.iter_mut().enumerate() {
        assert_eq!(m.read("a.md").as_deref(), Some(&b"ana's last"[..]));
        m.pass().await;
        let there = fake.project_files(project);
        let sent = |f: &testkit::server::ServerFile| f.content.as_deref() == Some(b"ana's last");
        assert!(there.iter().any(sent), "try {n}: {there:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn keep_theirs_deletes_the_copy_and_leaves_the_file() {
    let (fake, _bob, project, mut m) = two_versions().await;
    let copy = m.copy_row();
    let original = m.row("a.md");
    let shown = file(m.answer(&copy.id, CopyAnswer::KeepFile, true).await);
    assert_eq!(shown.id.as_str(), original.id);
    let f = on_server(&fake, &project, &original.id);
    assert_eq!((f.version, f.content.as_deref()), (2, Some(&b"bob's"[..])));
    assert_eq!(
        on_server(&fake, &project, &copy.id).state,
        FileState::Deleted
    );
    assert_eq!(m.read("a.md").as_deref(), Some(&b"bob's"[..]));
    assert_eq!(m.read(&copy.path), None);
    assert!(!m.store.file(&copy.id).unwrap().on_disk);
    assert!(
        m.view(&copy.id).copy.is_none(),
        "the copy is no longer open"
    );
    let r = m.pass().await;
    assert_eq!((r.sent, r.fetched, r.conflicts), (0, 0, 0), "{r:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn keep_both_makes_the_copy_a_file_of_its_own() {
    let (fake, _bob, project, mut m) = two_versions().await;
    let copy = m.copy_row();
    let shown = file(m.answer(&copy.id, CopyAnswer::KeepBoth, true).await);
    assert_eq!(shown.id.as_str(), copy.id);
    assert!(shown.copy.is_none() && shown.conflict_of.is_none());
    let c = on_server(&fake, &project, &copy.id);
    assert!(c.conflict_of.is_none());
    assert_eq!(c.state, FileState::Live);
    assert_eq!(m.read(&copy.path).as_deref(), Some(&b"ana's"[..]));
    assert_eq!(m.read("a.md").as_deref(), Some(&b"bob's"[..]));
    assert!(m.store.file(&copy.id).unwrap().conflict_of.is_none());
    let r = m.pass().await;
    assert_eq!((r.sent, r.fetched, r.conflicts), (0, 0, 0), "{r:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_that_changed_meanwhile_is_refused_and_nothing_moves() {
    let (fake, bob, project, mut m) = two_versions().await;
    let copy = m.copy_row();
    // Bob saves again before this machine has seen it.
    fake.save_project_file(&bob, &project, "a.md", b"bob's again", 2);
    let (status, body) = refused(m.answer(&copy.id, CopyAnswer::UseCopy, true).await);
    assert_eq!(status, 409);
    assert_eq!(body.error.code.known(), Some(rules::Code::Stale));
    assert_eq!(m.read("a.md").as_deref(), Some(&b"bob's"[..]));
    assert_eq!(m.read(&copy.path).as_deref(), Some(&b"ana's"[..]));
    assert!(m.store.file(&copy.id).unwrap().conflict_of.is_some());
    let c = on_server(&fake, &project, &copy.id);
    assert_eq!(c.state, FileState::Live);
    assert!(c.conflict_of.is_some());
    // Once this machine has the new version, the same answer goes through.
    m.pass().await;
    file(m.answer(&copy.id, CopyAnswer::UseCopy, true).await);
    assert_eq!(m.read("a.md").as_deref(), Some(&b"ana's"[..]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn with_no_team_server_nothing_moves() {
    let (fake, _bob, project, mut m) = two_versions().await;
    let copy = m.copy_row();
    // The sign-in isn't known: not "signed out", whose answer would be to sign in again.
    for sign_in in [
        SignIn::Waiting,
        SignIn::Unreadable(NotRead::Refused("Deny".into())),
        SignIn::Unreadable(NotRead::Failed("locked".into())),
    ] {
        let answered = m.answer_as(&copy.id, CopyAnswer::KeepBoth, sign_in).await;
        let (status, body) = refused(answered);
        assert_eq!(
            (status, body.error.code.known()),
            (503, Some(rules::Code::Unavailable))
        );
    }
    // Signed out.
    let (status, body) = refused(m.answer(&copy.id, CopyAnswer::KeepBoth, false).await);
    assert_eq!(
        (status, body.error.code.known()),
        (401, Some(rules::Code::SignedOut))
    );
    // The server can't be reached.
    fake.set_reachable(false);
    let (status, body) = refused(m.answer(&copy.id, CopyAnswer::KeepFile, true).await);
    assert_eq!(
        body.error.code.known(),
        Some(rules::Code::NoAnswer),
        "{status}"
    );
    fake.set_reachable(true);
    assert_eq!(m.read(&copy.path).as_deref(), Some(&b"ana's"[..]));
    assert!(m.store.file(&copy.id).unwrap().conflict_of.is_some());
    let c = on_server(&fake, &project, &copy.id);
    assert_eq!((c.state, c.conflict_of.is_some()), (FileState::Live, true));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_copy_with_an_edit_not_sent_offers_only_keep_both() {
    let (fake, _bob, _project, mut m) = two_versions().await;
    let copy = m.copy_row();
    m.put(&copy.path, b"ana's, edited");
    // The edit is found but not sent: the server can't be reached.
    fake.set_reachable(false);
    m.pass().await;
    let view = m.view(&copy.id).copy.unwrap();
    let allowed: Vec<_> = view.answers.iter().map(|a| a.allowed).collect();
    assert_eq!(allowed, [false, false, true]);
    assert_eq!(
        view.answers[0].reason.as_deref(),
        Some("The copy has an edit that isn't sent yet.")
    );
    let (status, _) = refused(m.answer(&copy.id, CopyAnswer::UseCopy, true).await);
    assert_eq!(status, 409);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_copy_another_machine_made_is_not_called_mine() {
    let fake = FakeServer::start().await;
    let ana = fake.add_person("ana");
    let team = fake.add_team(&ana);
    let project = fake.add_project(&team, "shop");
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.put("a.md", b"one");
    m.pass().await;
    let bob = fake.add_person("bob");
    fake.add_member(&team, &bob, rules::people::Role::Member);
    fake.save_project_file(&bob, &project, "a.md", b"two", 1);
    // Bob's second save was made on version 1: the server keeps it as a copy.
    fake.save_project_file(&bob, &project, "a.md", b"bob's other", 1);
    m.pass().await;
    let copy = m.copy_row();
    assert_eq!(m.read(&copy.path).as_deref(), Some(&b"bob's other"[..]));
    let view = m.view(&copy.id).copy.unwrap();
    assert!(!view.made_here);
    file(m.answer(&copy.id, CopyAnswer::UseCopy, true).await);
    assert_eq!(m.read("a.md").as_deref(), Some(&b"bob's other"[..]));
    assert_eq!(m.read(&copy.path), None);
}
