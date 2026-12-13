//! A cloud sandbox's project files against the test server (plan 07, 6 and 11.5): what its
//! cloud key reaches, through the client the hook uses (`Server::for_cloud`), and the files step
//! of each hook event (`files::cloud::at_event` with the real sandbox).

use api::project::*;
use api::requests::One;
use api::{FileWriteId, ProjectFileId, ProjectId};
use base64::Engine as _;
use local_core::files::blobs::sha256_hex;
use local_core::net::{Reply, Server};
use rules::Code;
use testkit::server::{FakeServer, new_id};

fn write(path: &str, text: &str) -> ProjectFileWrite {
    ProjectFileWrite {
        path: path.to_owned(),
        base_version: 0,
        content: base64::engine::general_purpose::STANDARD.encode(text),
        sha256: sha256_hex(text.as_bytes()),
        executable: false,
        session: None,
    }
}

async fn put(s: &Server, team: &str, project: &ProjectId, path: &str) -> Reply<serde_json::Value> {
    s.route(
        "project_file_write",
        &[
            team,
            project.as_str(),
            &new_id(),
            FileWriteId::new(new_id()).as_str(),
        ],
        None,
        Some(&write(path, "text")),
    )
    .await
}

#[tokio::test]
async fn a_cloud_key_reaches_its_repositorys_project_and_reads_its_shortcuts() {
    let fake = FakeServer::start().await;
    let ana = fake.add_person("ana");
    let team = fake.add_team(&ana);
    let repo = fake.add_repository(&team, "shop-web");
    let brand = fake.add_project(&team, "brand");
    let (status, _) = fake.save_project_file(&ana, &brand, "design/logo.md", b"logo", 0);
    assert_eq!(status, 200);
    let (status, _) = fake.save_project_file(&ana, &brand, "notes/secret.md", b"no", 0);
    assert_eq!(status, 200);
    fake.add_shortcut(&ana, &repo, &brand, "design/");
    let key = fake.add_cloud_key(&ana, &team, &repo);
    let s = Server::for_cloud(&fake.url, Some(key.clone())).unwrap();
    let t = team.as_str();

    // The scope: no project yet, the shortcut active.
    let Reply::Done { answer, .. } = s
        .route::<(), One<CloudKeyScope>>("cloud_key_scope", &[], None, None)
        .await
    else {
        panic!("a cloud key reads its scope");
    };
    let scope = answer.view;
    assert_eq!(scope.repository, repo);
    assert_eq!(scope.repository_name, "shop-web");
    assert!(scope.project.is_none());
    assert_eq!(scope.shortcuts.len(), 1);
    assert_eq!(
        scope.shortcuts[0].status.known(),
        Some(rules::project::ShortcutStatus::Active)
    );

    // The first start makes the repository's project.
    let own = ProjectId::new(new_id());
    let set = RepositoryProjectSet {
        project: own.clone(),
        name: Some("shop-web".into()),
        seen: None,
    };
    let Reply::Done { .. } = s
        .route::<_, One<RepositoryProject>>(
            "repository_project_set",
            &[t, repo.as_str()],
            None,
            Some(&set),
        )
        .await
    else {
        panic!("a cloud key attaches its repository's first project");
    };
    assert_eq!(fake.project_of(&repo), Some(own.clone()));
    assert_eq!(
        fake.surfaces("repository_project_set"),
        [Some("agent".into())]
    );

    // Its own project: written. The shortcut's: read under the prefix only, never written.
    assert!(matches!(
        put(&s, t, &own, "notes/a.md").await,
        Reply::Done { .. }
    ));
    let Reply::Refused { body, .. } = put(&s, t, &brand, "design/new.md").await else {
        panic!("a shortcut is read only");
    };
    assert_eq!(body.error.code.known(), Some(Code::NotAllowed));
    let Reply::Done { answer, .. } = s
        .route::<(), One<ProjectChanges>>(
            "project_changes",
            &[t, brand.as_str()],
            Some("after=0"),
            None,
        )
        .await
    else {
        panic!("a shortcut's files are read");
    };
    let paths: Vec<_> = answer.view.files.iter().map(|f| f.path.clone()).collect();
    assert_eq!(paths, ["design/logo.md"]);
    // A project it doesn't reach isn't there for it.
    let other = fake.add_project(&team, "other");
    let Reply::Refused { status, .. } = put(&s, t, &other, "a.md").await else {
        panic!("another project is not found");
    };
    assert_eq!(status, 404);
    // Never a delete.
    let file = ProjectFileId::new(new_id());
    let Reply::Refused { body, .. } = s
        .route::<_, serde_json::Value>(
            "project_file_delete",
            &[t, own.as_str(), file.as_str()],
            None,
            Some(&ProjectFileDelete {
                write: FileWriteId::new(new_id()),
                seen_version: 1,
            }),
        )
        .await
    else {
        panic!("a cloud key never deletes");
    };
    assert_eq!(body.error.code.known(), Some(Code::NotAllowed));

    // Its maker leaves: the key is refused.
    fake.remove_member(&team, &ana);
    let r = s
        .route::<(), One<CloudKeyScope>>("cloud_key_scope", &[], None, None)
        .await;
    assert!(matches!(r, Reply::SignedOut));
}

// ---- The files step of a real sandbox ----

use local_core::files::cloud::{self, CloudStep, RealSandbox, at_event};
use rules::session::HookEvent;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};
use store::{RepositorySpec, Store};

/// A cloud sandbox: a git checkout, its own agent-sync folders and store, and a cloud key.
struct Sandbox {
    dir: PathBuf,
    folders: platform::Folders,
    store: Store,
    repository: String,
    url: String,
    key: Option<String>,
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn git(top: &Path, args: &[&str]) -> String {
    let out = checkpoint::git::bare_command()
        .arg("-C")
        .arg(top)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap()
}

/// Dates a file a little in the past, so a scan takes it at once.
fn settle(at: &Path) {
    let f = std::fs::File::options().write(true).open(at).unwrap();
    f.set_modified(SystemTime::now() - Duration::from_secs(10))
        .unwrap();
}

impl Sandbox {
    fn new(fake: &FakeServer, key: Option<String>) -> Sandbox {
        let dir = std::env::temp_dir().join(format!("as-files-cloud-{}", new_id()));
        std::fs::create_dir_all(dir.join("top")).unwrap();
        let top = dir.join("top");
        git(&top, &["init", "-q"]);
        std::fs::write(top.join("README.md"), "hi\n").unwrap();
        git(&top, &["add", "-A"]);
        git(&top, &["commit", "-q", "-m", "first"]);
        let vars = platform::Vars {
            agent_sync_home: Some(dir.join("home/.agent-sync")),
            home: Some(dir.join("home")),
            user_id: Some("test".into()),
            ..platform::Vars::default()
        };
        let folders = platform::Folders::resolve(platform::Os::current(), &vars).unwrap();
        std::fs::create_dir_all(folders.data()).unwrap();
        std::fs::create_dir_all(folders.locks()).unwrap();
        let mut store = Store::open(&folders.data().join(store::FILE_NAME)).unwrap();
        let repository = store
            .ensure_repository(
                &RepositorySpec {
                    root_key: "github:1001".into(),
                    name: "shop-web".into(),
                },
                rules::Millis(1),
            )
            .unwrap()
            .id;
        Sandbox {
            dir,
            folders,
            store,
            repository,
            url: fake.url.clone(),
            key,
        }
    }

    fn top(&self) -> PathBuf {
        self.dir.join("top")
    }

    fn files(&self) -> PathBuf {
        self.top().join(".agent-sync/files")
    }

    fn put(&self, path: &str, text: &str) {
        let at = self.files().join(path);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(&at, text).unwrap();
        settle(&at);
    }

    fn read(&self, path: &str) -> Option<String> {
        std::fs::read_to_string(self.files().join(path)).ok()
    }

    /// One hook event's files step, started `ago` before now. Returns what was said. The line is
    /// due at a start only (the hook decides that for a tool without a start event).
    async fn at(&mut self, event: HookEvent, ago: Duration) -> Option<String> {
        let server = Server::for_cloud(&self.url, self.key.clone()).unwrap();
        let top = self.top();
        let mut s = RealSandbox::new(
            &mut self.store,
            &self.folders,
            server,
            top,
            self.repository.clone(),
        );
        let mut said = None;
        let due = event == HookEvent::Start;
        at_event(&mut s, event, Instant::now() - ago, due, |l| said = l).await;
        said
    }

    fn state(&self) -> cloud::CloudState {
        let bytes = std::fs::read(cloud::state_path(&self.folders, &self.top())).unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }
}

/// A team with a repository whose project has a plan, a brand project with a design folder, and
/// a cloud key of ana.
struct Team {
    fake: FakeServer,
    shop: ProjectId,
    brand: ProjectId,
    key: String,
}

async fn team() -> Team {
    let fake = FakeServer::start().await;
    let ana = fake.add_person("ana");
    let team = fake.add_team(&ana);
    let repo = fake.add_repository(&team, "shop-web");
    let shop = fake.add_project(&team, "shop");
    fake.set_repository_project(&repo, &shop);
    let (status, _) = fake.save_project_file(&ana, &shop, "notes/rollout.md", b"roll out", 0);
    assert_eq!(status, 200);
    let brand = fake.add_project(&team, "brand");
    let (status, _) = fake.save_project_file(&ana, &brand, "design/logo.md", b"logo", 0);
    assert_eq!(status, 200);
    let (status, _) = fake.save_project_file(&ana, &brand, "notes/other.md", b"other", 0);
    assert_eq!(status, 200);
    fake.add_shortcut(&ana, &repo, &brand, "design/");
    let key = fake.add_cloud_key(&ana, &team, &repo);
    Team {
        fake,
        shop,
        brand,
        key,
    }
}

fn server_paths(fake: &FakeServer, project: &ProjectId) -> Vec<String> {
    let mut paths: Vec<_> = fake
        .project_files(project)
        .into_iter()
        .filter(|f| f.content.is_some())
        .map(|f| f.path)
        .collect();
    paths.sort();
    paths
}

#[tokio::test]
async fn a_sandbox_start_puts_the_files_beside_the_repository_and_git_status_is_clean() {
    let t = team().await;
    let mut s = Sandbox::new(&t.fake, Some(t.key.clone()));
    let line = s
        .at(HookEvent::Start, Duration::ZERO)
        .await
        .expect("a line");
    assert!(line.contains(".agent-sync/files/shop/"), "{line}");
    assert!(line.contains(".agent-sync/files/README.md"), "{line}");
    assert_eq!(s.read("shop/notes/rollout.md").as_deref(), Some("roll out"));
    // The shortcut's files under its prefix, read only; nothing else of that project.
    assert_eq!(s.read("brand/design/logo.md").as_deref(), Some("logo"));
    assert_eq!(s.read("brand/notes/other.md"), None);
    let logo = std::fs::metadata(s.files().join("brand/design/logo.md")).unwrap();
    assert!(logo.permissions().readonly());
    let readme = s.read("README.md").expect("the list");
    assert!(readme.contains("shop/notes/rollout.md"), "{readme}");
    assert_eq!(
        git(
            &s.top(),
            &["status", "--porcelain", "--untracked-files=all"]
        ),
        ""
    );
    assert_eq!(
        s.state().project().map(|p| p.id.clone()),
        Some(t.shop.clone())
    );
}

#[tokio::test]
async fn the_first_start_of_a_repository_without_a_project_makes_it() {
    let fake = FakeServer::start().await;
    let ana = fake.add_person("ana");
    let team = fake.add_team(&ana);
    let repo = fake.add_repository(&team, "shop-web");
    let key = fake.add_cloud_key(&ana, &team, &repo);
    let mut s = Sandbox::new(&fake, Some(key));
    let line = s
        .at(HookEvent::Start, Duration::ZERO)
        .await
        .expect("a line");
    let made = fake.project_of(&repo).expect("the project was made");
    assert_eq!(s.state().project().map(|p| p.id.clone()), Some(made));
    assert!(line.contains(".agent-sync/files/shop-web/"), "{line}");
}

#[tokio::test]
async fn a_turn_end_sends_changed_files_and_a_shortcuts_files_never() {
    let t = team().await;
    let mut s = Sandbox::new(&t.fake, Some(t.key.clone()));
    s.at(HookEvent::Start, Duration::ZERO).await;
    s.put("shop/notes/new.md", "new");
    s.put("shop/personal/plans/p.md", "plan");
    // An agent changes a read-only file anyway.
    let logo = s.files().join("brand/design/logo.md");
    let mut perm = std::fs::metadata(&logo).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    perm.set_readonly(false);
    std::fs::set_permissions(&logo, perm).unwrap();
    s.put("brand/design/logo.md", "changed here");
    assert_eq!(s.at(HookEvent::TurnDone, Duration::ZERO).await, None);
    assert_eq!(
        server_paths(&t.fake, &t.shop),
        ["notes/new.md", "notes/rollout.md", "personal/plans/p.md"]
    );
    assert!(!t.fake.any_body_holds(b"changed here"));
    // The next fetch puts the team's version back (plan 07, 6.3), and still sends nothing.
    s.at(HookEvent::Prompt, Duration::ZERO).await;
    assert_eq!(s.read("brand/design/logo.md").as_deref(), Some("logo"));
    assert!(!t.fake.any_body_holds(b"changed here"));
    assert_eq!(
        server_paths(&t.fake, &t.brand),
        ["design/logo.md", "notes/other.md"]
    );
}

#[tokio::test]
async fn a_sandbox_never_sends_a_delete_and_puts_removed_files_back() {
    let t = team().await;
    let mut s = Sandbox::new(&t.fake, Some(t.key.clone()));
    s.at(HookEvent::Start, Duration::ZERO).await;
    std::fs::remove_file(s.files().join("shop/notes/rollout.md")).unwrap();
    s.at(HookEvent::Prompt, Duration::ZERO).await;
    assert_eq!(s.read("shop/notes/rollout.md").as_deref(), Some("roll out"));
    assert_eq!(t.fake.count("project_file_delete"), 0);
    assert_eq!(server_paths(&t.fake, &t.shop), ["notes/rollout.md"]);
}

#[tokio::test]
async fn no_key_means_no_files_and_the_step_ends_quietly() {
    let t = team().await;
    let mut s = Sandbox::new(&t.fake, None);
    assert_eq!(s.at(HookEvent::Start, Duration::ZERO).await, None);
    assert!(!s.files().exists());
    // A revoked key: the same.
    let mut s = Sandbox::new(&t.fake, Some(t.key.clone()));
    t.fake.revoke_cloud_key(&t.key);
    assert_eq!(s.at(HookEvent::Start, Duration::ZERO).await, None);
    assert!(!s.files().exists());
}

#[tokio::test]
async fn the_files_step_stops_at_its_deadline_and_the_next_event_finishes_it() {
    let t = team().await;
    let mut s = Sandbox::new(&t.fake, Some(t.key.clone()));
    s.at(HookEvent::Start, Duration::ZERO).await;
    s.put("shop/notes/late.md", "late");
    // A turn's end whose time is already over: nothing is sent.
    let over = CloudStep::TurnEnd.deadline() + Duration::from_secs(1);
    s.at(HookEvent::TurnDone, over).await;
    assert_eq!(server_paths(&t.fake, &t.shop), ["notes/rollout.md"]);
    // The next event sends it.
    s.at(HookEvent::End, Duration::ZERO).await;
    assert_eq!(
        server_paths(&t.fake, &t.shop),
        ["notes/late.md", "notes/rollout.md"]
    );
}

/// The agent's last write lands a moment before its turn ends, or before the session ends: the
/// step is the last chance in a sandbox, so it reads every file, however new, and sends it.
#[tokio::test]
async fn a_file_written_just_before_the_turn_ends_is_sent() {
    let t = team().await;
    let mut s = Sandbox::new(&t.fake, Some(t.key.clone()));
    s.at(HookEvent::Start, Duration::ZERO).await;
    // Written now, not dated back: changed less than 2 seconds ago.
    let at = s.files().join("shop/notes/idea.md");
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::write(&at, "an idea").unwrap();
    s.at(HookEvent::TurnDone, Duration::ZERO).await;
    assert_eq!(
        server_paths(&t.fake, &t.shop),
        ["notes/idea.md", "notes/rollout.md"]
    );
    std::fs::write(s.files().join("shop/notes/last.md"), "the last").unwrap();
    s.at(HookEvent::End, Duration::ZERO).await;
    assert_eq!(
        server_paths(&t.fake, &t.shop),
        ["notes/idea.md", "notes/last.md", "notes/rollout.md"]
    );
}
