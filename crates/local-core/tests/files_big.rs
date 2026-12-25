//! Big project files against the test team server and its fake bucket: a file over 1 MiB is sent
//! straight to the bucket (in one request, or in pieces, resumed after a break), fetched by
//! itself only up to this machine's setting and never in a sandbox, and a file not on this
//! machine is never taken for a deleted one.

use api::project::Projects;
use api::requests::One;
use api::{MachineId, ProjectId, TeamId};
use local_core::files::blobs::{Blobs, sha256_hex};
use local_core::files::{PassOptions, PassReport, folder_of, pass};
use local_core::net::{NetConfig, Reply, Server, http_client};
use rules::project_file::{FileState, FileSync, HeldBack, MAX_FILE_BYTES, Place};
use rules::project_media::{FileKind, PreviewSize, PreviewState};
use rules::project_presence::{Presence, UNSENT_NOT_FREED};
use rules::project_upload::{
    MAX_TEAM_BUCKET_BYTES, ONE_REQUEST_MAX_BYTES, TEAM_BUCKET_FULL, UploadState,
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};
use store::Store;
use testkit::server::{FakeServer, TestPerson, new_id};

/// A temporary folder, removed at the end.
struct Temp(PathBuf);

impl Temp {
    fn new() -> Temp {
        let p = std::env::temp_dir().join(format!("as-files-big-{}", new_id()));
        std::fs::create_dir_all(&p).unwrap();
        Temp(p)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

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

    fn put(&mut self, path: &str, bytes: &[u8]) {
        let at = self.folder().join(path);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(&at, bytes).unwrap();
        settle(&at);
    }

    /// A file of `size` bytes, mostly a hole on disk, with `seed` at a few places: big without
    /// writing all of it.
    fn put_sparse(&mut self, path: &str, size: u64, seed: u8) {
        use std::io::{Seek, SeekFrom, Write};
        let at = self.folder().join(path);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        let mut f = std::fs::File::create(&at).unwrap();
        f.set_len(size).unwrap();
        for off in [0, size / 3, size - 1] {
            f.seek(SeekFrom::Start(off)).unwrap();
            f.write_all(&[seed]).unwrap();
        }
        drop(f);
        settle(&at);
    }

    fn read(&mut self, path: &str) -> Option<Vec<u8>> {
        std::fs::read(self.folder().join(path)).ok()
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

    fn row(&mut self, path: &str) -> store::FileRow {
        self.store
            .file_at(&self.project, path)
            .unwrap()
            .unwrap_or_else(|| panic!("a row for {path}"))
    }

    /// The core stops and starts again: the same folders, a new connection to the store.
    fn restart(&mut self) {
        self.store = open_store(&self.folders);
    }
}

fn settle(at: &Path) {
    let f = std::fs::File::options().write(true).open(at).unwrap();
    f.set_modified(SystemTime::now() - Duration::from_secs(10))
        .unwrap();
}

fn options() -> PassOptions {
    PassOptions::core(Duration::from_secs(60))
}

fn sandbox() -> PassOptions {
    PassOptions {
        record_deletes: false,
        sandbox: true,
        ..options()
    }
}

/// A team with one project, a server with a bucket, and its owner.
async fn team(fake: &FakeServer) -> (TestPerson, TeamId, ProjectId) {
    fake.use_bucket(true);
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

/// Just over the size kept in the database, with a pattern so pieces differ.
fn big(seed: u8) -> Vec<u8> {
    (0..MAX_FILE_BYTES + 1)
        .map(|i| (i % 251) as u8 ^ seed)
        .collect()
}

fn hash_of(at: &Path) -> String {
    let m = std::fs::metadata(at).unwrap();
    let mtime = m
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos() as i64;
    local_core::files::bucket::hash_file(at, m.len(), mtime)
        .unwrap()
        .unwrap()
}

/// Successful `PUT`s of upload pieces, by piece number.
fn pieces_put(fake: &FakeServer) -> Vec<u32> {
    let mut out: Vec<u32> = fake
        .bucket_requests()
        .iter()
        .filter(|r| r.method == "PUT" && r.path.starts_with("upload/") && r.status == 200)
        .filter_map(|r| r.path.rsplit('/').next().and_then(|n| n.parse().ok()))
        .collect();
    out.sort();
    out
}

#[tokio::test]
async fn a_big_file_goes_to_the_bucket_in_one_request_and_is_never_copied() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass().await;
    let bytes = big(1);
    m.put("media/clip.mp4", &bytes);
    let r = m.pass().await;
    assert_eq!((&r.stopped, r.sent), (&None, 1), "{r:?}");
    let f = on_server(&fake, &project, "media/clip.mp4").expect("sent");
    assert!(f.content.as_deref() == Some(bytes.as_slice()));
    assert_eq!(pieces_put(&fake), [1]);
    let ups = fake.uploads();
    assert_eq!(ups.len(), 1);
    assert_eq!(ups[0].state, UploadState::Committed);
    // The file's bytes were never put in a request to the team server.
    assert!(!fake.any_body_holds(&bytes[..4096]));
    // Never copied into the blob folder: the file in the folder is the only copy here.
    let row = m.row("media/clip.mp4");
    assert!(!Blobs::new(&m.folders).has(&sha256_hex(&bytes)));
    assert_eq!(row.sync, FileSync::Synced);
    assert_eq!(row.presence, Some(Presence::Here));
    assert_eq!(row.head_place, Some(Place::Bucket));
    assert_eq!(m.store.transfers().unwrap(), vec![]);
}

#[tokio::test]
async fn a_file_over_64_mib_goes_in_pieces_and_a_break_resumes_after_a_restart() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass().await;
    let size = ONE_REQUEST_MAX_BYTES + 1;
    m.put_sparse("media/long.mov", size, 7);
    // The first piece's connection breaks: the pass stops, the others that went are kept.
    fake.cut_next_bucket_put();
    let r = m.pass().await;
    assert!(r.stopped.is_some(), "{r:?}");
    assert!(on_server(&fake, &project, "media/long.mov").is_none());
    let sent_before = pieces_put(&fake);
    assert!(sent_before.len() < 5, "{sent_before:?}");
    let transfer = m.store.transfers().unwrap();
    assert_eq!(transfer.len(), 1, "the upload shows how far it is");
    // A restart: the next pass asks what arrived and sends only the rest.
    m.restart();
    let r = m.pass().await;
    assert_eq!((&r.stopped, r.sent), (&None, 1), "{r:?}");
    assert_eq!(pieces_put(&fake), [1, 2, 3, 4, 5], "no piece went twice");
    let ups = fake.uploads();
    assert_eq!(ups.len(), 1, "the same upload went on");
    let f = on_server(&fake, &project, "media/long.mov").unwrap();
    let at = m.folder().join("media/long.mov");
    assert_eq!(f.content.as_ref().map(|c| c.len() as u64), Some(size));
    assert_eq!(sha256_hex(f.content.as_deref().unwrap()), hash_of(&at));
    assert_eq!(m.store.transfers().unwrap(), vec![]);
}

#[tokio::test]
async fn a_link_that_ran_out_is_asked_for_again() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass().await;
    m.put("a.bin", &big(2));
    fake.expire_next_bucket_put();
    let r = m.pass().await;
    assert_eq!((&r.stopped, r.sent), (&None, 1), "{r:?}");
    assert_eq!(
        fake.count("project_file_upload"),
        2,
        "fresh links were asked for"
    );
    assert!(on_server(&fake, &project, "a.bin").is_some());
}

#[tokio::test]
async fn a_file_changed_before_its_upload_finished_is_sent_again_as_it_is() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass().await;
    m.put("a.bin", &big(3));
    fake.cut_next_bucket_put();
    m.pass().await;
    let first = fake.uploads();
    assert_eq!(first.len(), 1);
    // Edited meanwhile: the upload is given up, and the new bytes go with a new id.
    let mut edited = big(3);
    edited.extend_from_slice(b"more");
    m.put("a.bin", &edited);
    m.pass().await;
    let r = m.pass().await;
    assert_eq!(r.stopped, None, "{r:?}");
    let ups = fake.uploads();
    assert_eq!(ups.len(), 2, "{ups:?}");
    let mut states: Vec<UploadState> = ups.iter().map(|u| u.state).collect();
    states.sort_by_key(|s| rules::ClosedList::as_str(*s));
    assert_eq!(states, [UploadState::Abandoned, UploadState::Committed]);
    let f = on_server(&fake, &project, "a.bin").unwrap();
    assert!(f.content.as_deref() == Some(edited.as_slice()));
}

/// The same size, another time: what an edit looks like to the guard of an upload.
fn edit_in_place(at: &Path, seed: u8, ago: u64) {
    std::fs::write(at, big(seed)).unwrap();
    let f = std::fs::File::options().write(true).open(at).unwrap();
    f.set_modified(SystemTime::now() - Duration::from_secs(ago))
        .unwrap();
}

fn upload_states(fake: &FakeServer) -> Vec<UploadState> {
    let mut states: Vec<UploadState> = fake.uploads().iter().map(|u| u.state).collect();
    states.sort_by_key(|s| rules::ClosedList::as_str(*s));
    states
}

#[tokio::test]
async fn a_file_changed_while_its_bytes_go_is_given_up_and_sent_again() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass().await;
    m.put("a.bin", &big(3));
    let at = m.folder().join("a.bin");
    fake.on_next_bucket_put(move || edit_in_place(&at, 4, 20));
    m.pass().await;
    assert_eq!(upload_states(&fake), [UploadState::Abandoned]);
    m.pass().await;
    assert_eq!(
        upload_states(&fake),
        [UploadState::Abandoned, UploadState::Committed]
    );
    let f = on_server(&fake, &project, "a.bin").unwrap();
    assert!(f.content.as_deref() == Some(big(4).as_slice()));
}

#[tokio::test]
async fn a_file_changed_between_two_tries_of_its_upload_is_given_up_and_sent_again() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass().await;
    m.put("a.bin", &big(3));
    fake.cut_next_bucket_put();
    m.pass().await;
    // The same size, recorded by the scan: the write in flight is the old bytes', and the
    // file in the folder now has others; they never go under the old SHA-256.
    let at = m.folder().join("a.bin");
    edit_in_place(&at, 5, 20);
    m.pass().await;
    m.pass().await;
    assert_eq!(
        upload_states(&fake),
        [UploadState::Abandoned, UploadState::Committed]
    );
    let f = on_server(&fake, &project, "a.bin").unwrap();
    assert!(f.content.as_deref() == Some(big(5).as_slice()));
}

#[tokio::test]
async fn an_upload_given_up_without_an_answer_is_given_up_again_later() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass().await;
    m.put("a.bin", &big(3));
    fake.cut_next_bucket_put();
    m.pass().await;
    edit_in_place(&m.folder().join("a.bin"), 5, 20);
    fake.refuse_once(
        "project_file_upload_abandon",
        rules::Refusal::with_message(rules::Code::Unavailable, "Not now."),
    );
    m.pass().await;
    assert_eq!(upload_states(&fake), [UploadState::Begun]);
    m.pass().await;
    m.pass().await;
    assert_eq!(
        upload_states(&fake),
        [UploadState::Abandoned, UploadState::Committed]
    );
    let f = on_server(&fake, &project, "a.bin").unwrap();
    assert!(f.content.as_deref() == Some(big(5).as_slice()));
}

#[tokio::test]
async fn a_full_bucket_holds_the_big_file_back_and_the_others_go_on() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass().await;
    fake.fill_team_bucket(&team, MAX_TEAM_BUCKET_BYTES);
    m.put("a.bin", &big(4));
    m.put("notes.md", b"small");
    let r = m.pass().await;
    assert_eq!(r.stopped, None, "{r:?}");
    let row = m.row("a.bin");
    assert_eq!(row.sync, FileSync::Refused);
    assert!(
        row.answer
            .as_deref()
            .unwrap_or("")
            .contains(TEAM_BUCKET_FULL),
        "{:?}",
        row.answer
    );
    assert!(on_server(&fake, &project, "notes.md").is_some());
    assert!(on_server(&fake, &project, "a.bin").is_none());
    let p = m.store.project(&m.project.clone()).unwrap();
    assert_eq!(p.stopped, None, "the project goes on");
}

#[tokio::test]
async fn a_server_without_a_bucket_keeps_holding_big_files_back() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    fake.use_bucket(false);
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass().await;
    m.put("a.bin", &big(5));
    let r = m.pass().await;
    assert_eq!(r.sent, 0, "{r:?}");
    let row = m.row("a.bin");
    assert_eq!(
        (row.sync, row.held),
        (FileSync::HeldBack, Some(HeldBack::TooLarge))
    );
    assert_eq!(row.disk_sha256, None, "never read");
    assert!(fake.bucket_requests().is_empty());
    assert_eq!(fake.count("project_file_upload"), 0);
    // The server gets a bucket: the file is read and sent.
    fake.use_bucket(true);
    m.pass().await;
    let r = m.pass().await;
    assert_eq!(r.stopped, None, "{r:?}");
    assert!(on_server(&fake, &project, "a.bin").is_some());
}

#[tokio::test]
async fn a_teammates_big_file_comes_by_itself_only_up_to_the_setting() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let bo = fake.add_person("bo");
    fake.add_member(&team, &bo, rules::people::Role::Member);
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass().await;
    let bytes = big(6);
    let (status, _) = fake.save_big_file(&bo, &project, "media/a.mp4", &bytes, 0);
    assert_eq!(status, 200);
    let r = m.pass().await;
    assert_eq!(r.stopped, None, "{r:?}");
    assert!(m.read("media/a.mp4").as_deref() == Some(bytes.as_slice()));
    let row = m.row("media/a.mp4");
    assert_eq!((row.presence, row.on_disk), (Some(Presence::Here), true));
    // Fetched by its link in ranges, never from the team server's database.
    assert_eq!(fake.count("project_file"), 0);
    // Over the setting: not here, and nothing in the folder.
    let s = m.store.files_settings().unwrap();
    m.store
        .change_files_settings(s.version, rules::project_presence::FETCH_UP_TO_MIN)
        .unwrap();
    fake.save_big_file(&bo, &project, "media/b.mp4", &big(7), 0);
    m.pass().await;
    let row = m.row("media/b.mp4");
    assert_eq!(
        (row.presence, row.on_disk),
        (Some(Presence::NotHere), false)
    );
    assert_eq!(m.read("media/b.mp4"), None);
}

#[tokio::test]
async fn a_file_not_here_is_never_taken_for_a_deleted_one() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let bo = fake.add_person("bo");
    fake.add_member(&team, &bo, rules::people::Role::Member);
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass().await;
    let s = m.store.files_settings().unwrap();
    m.store
        .change_files_settings(s.version, rules::project_presence::FETCH_UP_TO_MIN)
        .unwrap();
    // First seen on this machine: not here.
    fake.save_big_file(&bo, &project, "media/a.mp4", &big(8), 0);
    let r = m.pass().await;
    assert_eq!(r.stopped, None, "{r:?}");
    // Passes, a restart, a full scan as the last pass of a session: nothing is deleted.
    m.pass().await;
    m.restart();
    m.pass().await;
    m.pass_with(&PassOptions {
        last: true,
        ..options()
    })
    .await;
    assert_eq!(fake.count("project_file_delete"), 0);
    let f = on_server(&fake, &project, "media/a.mp4").unwrap();
    assert_eq!(f.state, rules::project_file::FileState::Live);
    let row = m.row("media/a.mp4");
    assert_eq!(
        (row.sync, row.presence),
        (FileSync::Synced, Some(Presence::NotHere))
    );
    // A part file of a fetch is never a file of the project.
    let part = m.folder().join("media/.a.mp4.rondun.part");
    std::fs::create_dir_all(part.parent().unwrap()).unwrap();
    std::fs::write(&part, b"part").unwrap();
    settle(&part);
    m.pass().await;
    assert!(
        m.store
            .file_at(&m.project.clone(), "media/.a.mp4.rondun.part")
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn a_sandbox_fetches_no_big_file_by_itself() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let bo = fake.add_person("bo");
    fake.add_member(&team, &bo, rules::people::Role::Member);
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass_with(&sandbox()).await;
    fake.save_big_file(&bo, &project, "media/a.mp4", &big(9), 0);
    let r = m.pass_with(&sandbox()).await;
    assert_eq!(r.stopped, None, "{r:?}");
    assert_eq!(m.read("media/a.mp4"), None);
    assert!(fake.bucket_requests().is_empty(), "nothing was fetched");
    assert_eq!(m.row("media/a.mp4").presence, Some(Presence::NotHere));
}

/// A sandbox's pass with the file at `path` asked for (`rondun files get|put`).
fn asked(path: &str) -> PassOptions {
    PassOptions {
        asked: Some(path.to_owned()),
        ..sandbox()
    }
}

#[tokio::test]
async fn a_sandbox_reads_and_sends_a_big_file_only_when_asked() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass_with(&sandbox()).await;
    let video = big(41);
    m.put("media/v.mp4", &video);
    m.put("notes.md", b"small goes");
    let r = m.pass_with(&sandbox()).await;
    assert_eq!(r.stopped, None, "{r:?}");
    // Recorded, unread, and waiting with a plain reason; the small file went.
    let row = m.row("media/v.mp4");
    assert_eq!(
        (row.sync, row.held, row.disk_sha256.as_deref()),
        (FileSync::HeldBack, Some(HeldBack::AskToSend), None)
    );
    assert!(on_server(&fake, &project, "notes.md").is_some());
    assert!(on_server(&fake, &project, "media/v.mp4").is_none());
    assert!(fake.bucket_requests().is_empty());
    // Another pass leaves it as it is.
    m.pass_with(&sandbox()).await;
    assert_eq!(m.row("media/v.mp4").held, Some(HeldBack::AskToSend));
    assert!(fake.uploads().is_empty());
    // Asked for: read now, and sent.
    let row = local_core::files::put::read_in_place(
        &mut m.store,
        &m.folders,
        &m.project.clone(),
        "media/v.mp4",
        rules::Millis(1),
    )
    .unwrap();
    assert_eq!(row.sync, FileSync::Pending);
    // A hook's pass still leaves it.
    m.pass_with(&sandbox()).await;
    assert!(on_server(&fake, &project, "media/v.mp4").is_none());
    let r = m.pass_with(&asked("media/v.mp4")).await;
    assert_eq!(r.stopped, None, "{r:?}");
    assert_eq!(m.row("media/v.mp4").sync, FileSync::Synced);
    let sent = on_server(&fake, &project, "media/v.mp4").unwrap().id;
    assert!(fake.file_bytes(&sent).unwrap() == video);
}

#[tokio::test]
async fn a_sandbox_fetches_a_big_file_when_asked_and_its_tool_says_how() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let bo = fake.add_person("bo");
    fake.add_member(&team, &bo, rules::people::Role::Member);
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass_with(&sandbox()).await;
    let clip = big(42);
    fake.save_big_file(&bo, &project, "media/clip.mp4", &clip, 0);
    m.pass_with(&sandbox()).await;
    // The agent's tool: the command to run, and nothing waits as coming.
    let socket = Socket::of(&m);
    socket.local.in_sandbox(true);
    let h = socket.session(&m.project);
    let got = socket.tool(
        "sync_file_get",
        json!({"session": h, "path": "media/clip.mp4"}),
    );
    assert_eq!(got["run"], "rondun files get media/clip.mp4");
    assert_eq!(got["file"]["stored"]["presence"], "not_here");
    assert_eq!(m.row("media/clip.mp4").presence, Some(Presence::NotHere));
    // The command: Get, then a pass that fetches only that file. A hook's pass doesn't.
    let id = m.row("media/clip.mp4").id;
    m.store.get_asked(&id).unwrap();
    m.pass_with(&sandbox()).await;
    assert!(fake.bucket_requests().is_empty());
    let r = m.pass_with(&asked("media/clip.mp4")).await;
    assert_eq!(r.stopped, None, "{r:?}");
    assert!(m.read("media/clip.mp4").as_deref() == Some(clip.as_slice()));
    assert_eq!(m.row("media/clip.mp4").presence, Some(Presence::Here));
}

#[tokio::test]
async fn an_upload_starts_no_piece_after_its_time_in_the_pass() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass().await;
    m.put_sparse("media/raw.mov", 70 * 1_048_576, 3);
    let none = PassOptions {
        transfer_time: Duration::ZERO,
        ..options()
    };
    let r = m.pass_with(&none).await;
    assert_eq!(r.failed, None, "{r:?}");
    assert!(pieces_put(&fake).is_empty(), "{:?}", pieces_put(&fake));
    assert!(on_server(&fake, &project, "media/raw.mov").is_none());
    m.pass().await;
    assert_eq!(pieces_put(&fake), [1, 2, 3, 4, 5]);
    assert!(on_server(&fake, &project, "media/raw.mov").is_some());
}

#[tokio::test]
async fn a_long_fetch_goes_on_over_passes_and_never_holds_up_another_project() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mill = fake.add_project(&team, "mill");
    let bo = fake.add_person("bo");
    fake.add_member(&team, &bo, rules::people::Role::Member);
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    // This machine follows a second project too.
    let Reply::Done { answer, .. } = m
        .server
        .route::<(), One<Projects>>("projects", &[team.as_str()], None, None)
        .await
    else {
        panic!("the team's projects are listed");
    };
    let view = answer
        .view
        .projects
        .into_iter()
        .find(|p| p.id == mill)
        .unwrap();
    let mill_id = m.store.seen_project(&view, &|_: &str| false).unwrap().id;
    let o = PassOptions {
        transfer_time: Duration::from_millis(150),
        ..options()
    };
    m.pass_with(&o).await;
    // An 8 MiB file on a slow link: about two seconds.
    let clip: Vec<u8> = (0..8 * 1_048_576u32).map(|i| (i % 249) as u8).collect();
    fake.save_big_file(&bo, &project, "media/clip.mp4", &clip, 0);
    fake.pace_bucket_gets(256 * 1024, Duration::from_millis(60));
    let mut passes = 0;
    while m.read("media/clip.mp4").is_none() {
        passes += 1;
        assert!(passes < 60, "the fetch ends");
        let started = Instant::now();
        let r = m.pass_with(&o).await;
        assert_eq!(r.failed, None, "{r:?}");
        assert!(
            started.elapsed() < Duration::from_millis(1200),
            "a pass took {:?}",
            started.elapsed()
        );
        // The other project syncs meanwhile.
        let note = format!("note {passes}");
        fake.save_project_file(&bo, &mill, "notes.md", note.as_bytes(), (passes - 1) as i64);
        let mill_pass = pass(&mut m.store, &m.folders, &mill_id, Some(&m.server), &o).await;
        assert_eq!(mill_pass.failed, None, "{mill_pass:?}");
        let p = m.store.project(&mill_id).unwrap();
        let at = folder_of(&m.folders, &p).join("notes.md");
        assert_eq!(std::fs::read(at).unwrap(), note.as_bytes());
    }
    assert!(passes >= 3, "it took {passes} passes");
    assert!(m.read("media/clip.mp4").unwrap() == clip);
    // Each pass went on from where the last stopped.
    let starts: Vec<u64> = fake
        .bucket_requests()
        .iter()
        .filter(|r| r.method == "GET" && r.path.starts_with("object/"))
        .map(|r| {
            r.range
                .as_deref()
                .and_then(|h| h.strip_prefix("bytes=")?.strip_suffix('-')?.parse().ok())
                .unwrap_or(0)
        })
        .collect();
    assert!(starts.len() >= 3, "{starts:?}");
    assert!(starts.windows(2).all(|w| w[0] < w[1]), "{starts:?}");
}

fn age(at: &Path, secs: u64) {
    let f = std::fs::File::options().write(true).open(at).unwrap();
    f.set_modified(SystemTime::now() - Duration::from_secs(secs))
        .unwrap();
}

#[tokio::test]
async fn part_files_no_transfer_owns_are_removed_once_old() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let bo = fake.add_person("bo");
    fake.add_member(&team, &bo, rules::people::Role::Member);
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass().await;
    // A fetch whose time in the pass ran out: its part file goes on in the next, however old.
    let clip = big(70);
    fake.save_big_file(&bo, &project, "media/clip.mp4", &clip, 0);
    fake.pace_bucket_gets(128 * 1024, Duration::from_millis(50));
    m.pass_with(&PassOptions {
        transfer_time: Duration::from_millis(120),
        ..options()
    })
    .await;
    let owned = m.folder().join("media/.clip.mp4.rondun.part");
    assert!(std::fs::metadata(&owned).unwrap().len() > 0);
    age(&owned, 2 * 3600);
    // Left by a fetch of a file that went away, and by a put cut by a stop.
    let dir = m.folder().join("media");
    let left = [
        dir.join(".gone.mp4.rondun.part"),
        dir.join(".raw.mov.4b0e7c1e-5d7c-4a35-9a43-0c1f1d7e2a10.rondun.part"),
    ];
    for at in &left {
        std::fs::write(at, b"half").unwrap();
        age(at, 2 * 3600);
    }
    let fresh = dir.join(".new.mov.rondun.part");
    std::fs::write(&fresh, b"going").unwrap();
    let r = m.pass().await;
    assert_eq!(r.failed, None, "{r:?}");
    for at in &left {
        assert!(!at.exists(), "{}", at.display());
    }
    assert!(fresh.exists(), "a part written a moment ago stays");
    assert!(m.read("media/clip.mp4").unwrap() == clip);
    let gets: Vec<Option<String>> = fake
        .bucket_requests()
        .iter()
        .filter(|r| r.method == "GET" && r.path.starts_with("object/"))
        .map(|r| r.range.clone())
        .collect();
    assert_eq!(gets.len(), 2, "{gets:?}");
    assert!(
        gets[1].as_deref().is_some_and(|r| r != "bytes=0-"),
        "{gets:?}"
    );
}

#[tokio::test]
async fn get_cancel_and_free() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let bo = fake.add_person("bo");
    fake.add_member(&team, &bo, rules::people::Role::Member);
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass().await;
    let s = m.store.files_settings().unwrap();
    m.store
        .change_files_settings(s.version, rules::project_presence::FETCH_UP_TO_MIN)
        .unwrap();
    let bytes = big(10);
    fake.save_big_file(&bo, &project, "a.mp4", &bytes, 0);
    m.pass().await;
    let id = m.row("a.mp4").id;
    // Get, cut short: the part stays, and Cancel removes it.
    m.store.get_asked(&id).unwrap();
    fake.cut_next_bucket_get(1000);
    m.pass().await;
    let part = m.folder().join(".a.mp4.rondun.part");
    assert!(part.exists(), "the part fetched is kept to go on from");
    let p = m.store.project(&m.project.clone()).unwrap();
    let row = local_core::files::presence::cancel(&mut m.store, &m.folders, &p, &id).unwrap();
    assert_eq!(row.presence, Some(Presence::NotHere));
    assert!(!part.exists());
    // Get again: here.
    m.store.get_asked(&id).unwrap();
    m.pass().await;
    assert!(m.read("a.mp4").as_deref() == Some(bytes.as_slice()));
    assert_eq!(m.row("a.mp4").presence, Some(Presence::Here));
    // Free: out of the folder, and nothing sent: the team keeps it.
    let row = local_core::files::presence::free(&mut m.store, &m.folders, &p, &id).unwrap();
    assert_eq!(
        (row.presence, row.on_disk),
        (Some(Presence::NotHere), false)
    );
    assert_eq!(m.read("a.mp4"), None);
    let r = m.pass().await;
    assert_eq!(r.sent, 0, "{r:?}");
    assert_eq!(fake.count("project_file_delete"), 0);
}

/// The project with a big file of a teammate that isn't on Ana's machine: on its way, with the
/// download cut (`coming`), or one that doesn't come by itself.
async fn a_big_file_away(
    fake: &FakeServer,
    theirs: &[u8],
    coming: bool,
) -> (TestPerson, TeamId, ProjectId, Machine) {
    let (ana, team, project) = team(fake).await;
    let bo = fake.add_person("bo");
    fake.add_member(&team, &bo, rules::people::Role::Member);
    let mut m = Machine::of(fake, &ana, &team, &project).await;
    m.pass().await;
    if coming {
        fake.cut_next_bucket_get(1000);
    } else {
        let s = m.store.files_settings().unwrap();
        m.store
            .change_files_settings(s.version, rules::project_presence::FETCH_UP_TO_MIN)
            .unwrap();
    }
    fake.save_big_file(&bo, &project, "a.mp4", theirs, 0);
    m.pass().await;
    let row = m.row("a.mp4");
    let away = match coming {
        true => Presence::Coming,
        false => Presence::NotHere,
    };
    assert_eq!((row.presence, row.on_disk), (Some(away), false));
    (ana, team, project, m)
}

/// Somebody saves a file where the team has a big one that never was on this machine. They never saw
/// that one, so the two are kept side by side, as with a small file.
#[tokio::test]
async fn a_save_where_a_big_file_never_came_is_a_copy_beside_it() {
    let (theirs, mine) = (big(60), big(61));
    for coming in [false, true] {
        for text in [&b"saved here"[..], &mine] {
            let why = format!("coming {coming}, {} bytes", text.len());
            let fake = FakeServer::start().await;
            let (_, _, project, mut m) = a_big_file_away(&fake, &theirs, coming).await;
            m.put("a.mp4", text);
            for _ in 0..4 {
                m.pass().await;
            }
            let there = on_server(&fake, &project, "a.mp4").unwrap();
            assert_eq!(there.version, 1, "{why}");
            assert!(there.content.as_deref() == Some(&theirs[..]), "{why}");
            let copy = copy_of(&fake, &project, "a.mp4");
            assert!(copy.content.as_deref() == Some(text), "{why}");
            assert!(m.read(&copy.path).as_deref() == Some(text), "{why}");
            let here = coming.then_some(&theirs[..]);
            assert!(m.read("a.mp4").as_deref() == here, "{why}");
            assert_eq!(fake.project_files(&project).len(), 2, "{why}");
            let r = m.pass().await;
            assert_eq!((r.sent, r.fetched, r.left), (0, 0, 0), "{why}: {r:?}");
        }
    }
}

/// A big file that isn't here is written over as any file by whoever knew it: a person who had it
/// and gave its space back, or a tool that names the version it replaces. The same bytes put there
/// are the team's file.
#[tokio::test]
async fn a_save_over_a_big_file_known_here_is_its_next_version() {
    let theirs = big(62);
    for how in ["freed", "named by a tool", "the same bytes"] {
        let fake = FakeServer::start().await;
        let (_, _, project, mut m) = a_big_file_away(&fake, &theirs, false).await;
        let row = m.row("a.mp4");
        match how {
            "freed" => {
                m.store.get_asked(&row.id).unwrap();
                m.pass().await;
                assert!(m.read("a.mp4").as_deref() == Some(&theirs[..]));
                let p = m.store.project(&m.project.clone()).unwrap();
                local_core::files::presence::free(&mut m.store, &m.folders, &p, &row.id).unwrap();
                assert_eq!(m.read("a.mp4"), None);
                m.put("a.mp4", b"the next one");
            }
            "named by a tool" => {
                local_core::files::local::write_text(
                    &mut m.store,
                    &m.folders,
                    &m.project,
                    "a.mp4",
                    "the next one",
                    row.head_sha256.as_deref(),
                    rules::project_file::VersionSource::Tool,
                    None,
                    rules::Millis(1_800_000_000_000),
                )
                .unwrap();
            }
            _ => m.put("a.mp4", &theirs),
        }
        for _ in 0..3 {
            let r = m.pass().await;
            assert_eq!(r.conflicts, 0, "{how}: {r:?}");
        }
        let there = fake.project_files(&project);
        assert_eq!(there.len(), 1, "{how}: {there:?}");
        let (version, text) = match how {
            "the same bytes" => (1, &theirs[..]),
            _ => (2, &b"the next one"[..]),
        };
        assert_eq!(there[0].version, version, "{how}");
        assert!(there[0].content.as_deref() == Some(text), "{how}");
        assert!(m.read("a.mp4").as_deref() == Some(text), "{how}");
    }
}

#[tokio::test]
async fn free_never_touches_a_file_with_changes_not_sent() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass().await;
    m.put("a.bin", &big(11));
    m.pass().await;
    let mut edited = big(11);
    edited[0] ^= 1;
    m.put("a.bin", &edited);
    // Recorded, not sent yet.
    m.pass_with(&PassOptions {
        push: false,
        pull: false,
        ..options()
    })
    .await;
    let id = m.row("a.bin").id;
    let p = m.store.project(&m.project.clone()).unwrap();
    let err = local_core::files::presence::free(&mut m.store, &m.folders, &p, &id).unwrap_err();
    assert!(err.to_string().contains(UNSENT_NOT_FREED), "{err}");
    assert!(m.read("a.bin").as_deref() == Some(edited.as_slice()));
}

#[tokio::test]
async fn a_newer_version_moves_a_file_changed_since_the_scan_aside_before_it_replaces_it() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let bo = fake.add_person("bo");
    fake.add_member(&team, &bo, rules::people::Role::Member);
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass().await;
    fake.save_big_file(&bo, &project, "a.mp4", &big(12), 0);
    m.pass().await;
    assert_eq!(m.row("a.mp4").presence, Some(Presence::Here));
    // Bo saves a newer version; here the file is being edited (too new for the scan).
    let newer = big(13);
    fake.save_big_file(&bo, &project, "a.mp4", &newer, 1);
    let mut mine = big(12);
    mine[5] ^= 1;
    std::fs::write(m.folder().join("a.mp4"), &mine).unwrap();
    m.pass().await;
    assert!(m.read("a.mp4").as_deref() == Some(newer.as_slice()));
    let aside: Vec<String> = std::fs::read_dir(m.folder())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("a (") || n.contains("this machine"))
        .collect();
    assert_eq!(aside.len(), 1, "{aside:?}");
    assert!(
        std::fs::read(m.folder().join(&aside[0])).unwrap() == mine,
        "the change is kept"
    );
}

/// Somebody saves the file right after the team's newer version took its place, before its size and
/// date are noted. The next pass that only looks at those sends it.
#[tokio::test]
async fn a_save_right_after_a_big_version_arrived_is_sent_at_once() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let bo = fake.add_person("bo");
    fake.add_member(&team, &bo, rules::people::Role::Member);
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass().await;
    let names = ["a.mp4", "b.mp4", "c.mp4", "d.mp4", "e.mp4", "f.mp4"];
    for name in names {
        fake.save_big_file(&bo, &project, name, &big(12), 0);
    }
    m.pass().await;
    let mut newer = big(13);
    newer.push(1);
    let there = newer.len() as u64;
    for name in names {
        assert_eq!(m.row(name).presence, Some(Presence::Here));
        fake.save_big_file(&bo, &project, name, &newer, 1);
    }
    let mut mine = big(14);
    mine.push(2);
    let (folder, text) = (m.folder(), mine.clone());
    let saver = std::thread::spawn(move || {
        let end = std::time::Instant::now() + Duration::from_secs(20);
        for name in names {
            std::fs::write(folder.join(format!("{name}.new")), &text).unwrap();
        }
        let mut waits = names.to_vec();
        while !waits.is_empty() {
            assert!(std::time::Instant::now() < end, "{waits:?}");
            waits.retain(|name| {
                let at = folder.join(name);
                let came = std::fs::metadata(&at).is_ok_and(|m| m.len() == there);
                !came || std::fs::rename(folder.join(format!("{name}.new")), &at).is_err()
            });
        }
    });
    m.pass().await;
    saver.join().unwrap();
    // Their dates stay as they are: only their age lets the next pass take them.
    tokio::time::sleep(Duration::from_millis(2100)).await;
    m.pass().await;
    let is_there = |name: &&str| on_server(&fake, &project, name).unwrap().version == 3;
    let waits: Vec<_> = names.iter().filter(|name| !is_there(name)).collect();
    assert!(waits.is_empty(), "{waits:?} wait");
    assert!(
        names
            .iter()
            .all(|name| m.read(name).as_deref() == Some(mine.as_slice()))
    );
}

#[tokio::test]
async fn bytes_that_dont_match_their_sha256_leave_the_folder_as_it_was() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let bo = fake.add_person("bo");
    fake.add_member(&team, &bo, rules::people::Role::Member);
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass().await;
    let first = big(14);
    fake.save_big_file(&bo, &project, "a.mp4", &first, 0);
    m.pass().await;
    assert!(m.read("a.mp4").as_deref() == Some(first.as_slice()));
    fake.save_big_file(&bo, &project, "a.mp4", &big(15), 1);
    let file = on_server(&fake, &project, "a.mp4").unwrap().id;
    fake.damage_file_bytes(&file);
    m.pass().await;
    assert!(m.read("a.mp4").as_deref() == Some(first.as_slice()));
    assert_eq!(m.row("a.mp4").base_version, 1);
    assert!(!m.folder().join(".a.mp4.rondun.part").exists());
    // A file coming whose bytes don't match stays not here.
    fake.save_big_file(&bo, &project, "b.mp4", &big(16), 0);
    let b = on_server(&fake, &project, "b.mp4").unwrap().id;
    fake.damage_file_bytes(&b);
    m.pass().await;
    assert_eq!(m.read("b.mp4"), None);
    assert_eq!(m.row("b.mp4").presence, Some(Presence::NotHere));
}

#[tokio::test]
async fn a_version_whose_bytes_fail_their_sha256_waits_for_a_get_or_a_newer_one() {
    use rules::project_presence::FetchFailure;
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let bo = fake.add_person("bo");
    fake.add_member(&team, &bo, rules::people::Role::Member);
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass().await;
    let first = big(30);
    fake.save_big_file(&bo, &project, "a.mp4", &first, 0);
    m.pass().await;
    fake.save_big_file(&bo, &project, "a.mp4", &big(31), 1);
    let a = on_server(&fake, &project, "a.mp4").unwrap().id;
    fake.damage_file_bytes(&a);
    m.pass().await;
    let links = fake.count("project_file_link");
    // Here, it keeps the version it has, says why, and doesn't fetch the bad one again.
    m.pass().await;
    assert_eq!(
        fake.count("project_file_link"),
        links,
        "not fetched again by itself"
    );
    let row = m.row("a.mp4");
    assert_eq!(
        (row.presence, row.fetch_failed, row.fetch_failed_version),
        (Some(Presence::Here), Some(FetchFailure::BadBytes), Some(2))
    );
    assert!(m.read("a.mp4").as_deref() == Some(first.as_slice()));
    use rules::ClosedList;
    let entry = local_core::files::stored::entry(&Blobs::new(&m.folders), None, &row).unwrap();
    assert_eq!(
        entry.fetch_failed.map(|f| f.line),
        Some(FetchFailure::BadBytes.label().to_owned())
    );
    // A Get tries again.
    m.store.get_asked(&row.id).unwrap();
    m.pass().await;
    assert_eq!(
        fake.count("project_file_link"),
        links + 1,
        "a Get tries again"
    );
    m.pass().await;
    assert_eq!(fake.count("project_file_link"), links + 1);
    // A newer version comes by itself.
    let third = big(32);
    fake.save_big_file(&bo, &project, "a.mp4", &third, 2);
    m.pass().await;
    assert!(m.read("a.mp4").as_deref() == Some(third.as_slice()));
    assert_eq!(m.row("a.mp4").fetch_failed, None);

    // Not here: it stays not here until a newer version comes, which comes by itself.
    fake.save_big_file(&bo, &project, "b.mp4", &big(33), 0);
    let b = on_server(&fake, &project, "b.mp4").unwrap().id;
    fake.damage_file_bytes(&b);
    m.pass().await;
    let links = fake.count("project_file_link");
    m.pass().await;
    assert_eq!(fake.count("project_file_link"), links);
    let row = m.row("b.mp4");
    assert_eq!(
        (row.presence, row.fetch_failed),
        (Some(Presence::NotHere), Some(FetchFailure::BadBytes))
    );
    let good = big(34);
    fake.save_big_file(&bo, &project, "b.mp4", &good, 1);
    m.pass().await;
    assert!(m.read("b.mp4").as_deref() == Some(good.as_slice()));
    let row = m.row("b.mp4");
    assert_eq!(
        (row.presence, row.fetch_failed),
        (Some(Presence::Here), None)
    );
}

#[tokio::test]
async fn a_conflict_keeps_both_big_files() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let bo = fake.add_person("bo");
    fake.add_member(&team, &bo, rules::people::Role::Member);
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass().await;
    m.put("a.mp4", &big(17));
    m.pass().await;
    // Bo saves a newer version; here the file was edited on the old one.
    let theirs = big(18);
    fake.save_big_file(&bo, &project, "a.mp4", &theirs, 1);
    let mut mine = big(17);
    mine[9] ^= 1;
    m.put("a.mp4", &mine);
    let r = m.pass().await;
    assert_eq!(r.conflicts, 1, "{r:?}");
    let copy = fake
        .project_files(&project)
        .into_iter()
        .find(|f| f.conflict_of.is_some())
        .expect("a conflict copy");
    assert!(copy.content.as_deref() == Some(mine.as_slice()));
    // Here: the copy is this machine's file, moved to its path; the original is the team's.
    assert!(m.read(&copy.path).as_deref() == Some(mine.as_slice()));
    assert!(m.read("a.mp4").as_deref() == Some(theirs.as_slice()));
    assert_eq!(m.row("a.mp4").sync, FileSync::Synced);
    assert_eq!(m.row(&copy.path).sync, FileSync::Synced);
    let again = m.pass().await;
    assert_eq!((again.sent, again.changed), (0, 0), "{again:?}");
}

/// A big file made here where the team made a small one, whose text doesn't arrive at first. The
/// team deletes its file meanwhile: the copy keeps the big one, and nothing is at the path.
#[tokio::test]
async fn a_big_files_conflict_that_waits_ends_with_the_teams_delete() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass().await;
    let (status, _) = fake.save_project_file(&ana, &project, "a.bin", b"small", 0);
    assert_eq!(status, 200);
    m.put("a.bin", &big(19));
    fake.lose_answer_once("project_file");
    m.pass().await;
    assert_eq!(m.row("a.bin").sync, FileSync::Conflict);
    let id = on_server(&fake, &project, "a.bin").unwrap().id;
    assert_eq!(fake.delete_project_file(&ana, &id).0, 200);
    fake.lose_answer_once("project_file");
    m.pass().await;
    for _ in 0..2 {
        let r = m.pass().await;
        assert_eq!(r.failed, None, "{r:?}");
    }
    assert_eq!(m.read("a.bin"), None);
    let row = m.row("a.bin");
    assert_eq!((row.id.as_str(), row.on_disk), (id.as_str(), false));
    assert_eq!((row.sync, row.presence), (FileSync::Synced, None));
    assert_eq!((row.base_version, row.base_deleted), (2, true));
    let copy = copy_of(&fake, &project, "a.bin");
    assert!(m.read(&copy.path).as_deref() == Some(big(19).as_slice()));
    let again = m.pass().await;
    assert_eq!((again.sent, again.changed), (0, 0), "{again:?}");
}

/// As a rondun before 0.2.21 left a big file that two machines had made at one path: not in the
/// folder, under an id of its own. It takes the team's when the list is read again, and is one file
/// here, or none once the team deleted it.
#[tokio::test]
async fn a_big_file_not_here_under_an_id_of_its_own_takes_the_teams() {
    for deleted in [false, true] {
        let fake = FakeServer::start().await;
        let (ana, team, project) = team(&fake).await;
        let mut m = Machine::of(&fake, &ana, &team, &project).await;
        let s = m.store.files_settings().unwrap();
        m.store
            .change_files_settings(s.version, rules::project_presence::FETCH_UP_TO_MIN)
            .unwrap();
        fake.save_big_file(&ana, &project, "a.mp4", &big(20), 0);
        m.pass().await;
        assert_eq!(m.row("a.mp4").presence, Some(Presence::NotHere));
        let id = m.row("a.mp4").id;
        let db = m.folders.data().join(store::FILE_NAME);
        let db = rusqlite::Connection::open(db).unwrap();
        db.execute_batch(&format!(
            "PRAGMA foreign_keys = OFF;
             UPDATE project_files SET id = 'own' WHERE id = '{id}';
             UPDATE project_file_versions SET file_id = 'own' WHERE file_id = '{id}';"
        ))
        .unwrap();
        match deleted {
            true => fake.delete_project_file(&ana, &api::ProjectFileId::new(&id)),
            false => fake.save_big_file(&ana, &project, "a.mp4", &big(21), 1),
        };
        m.store.reset_cursor(&m.project).unwrap();
        for _ in 0..2 {
            let r = m.pass().await;
            assert_eq!((&r.failed, r.sent), (&None, 0), "{r:?}");
        }
        let rows = m.store.files(&m.project).unwrap();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!((&rows[0].id, rows[0].head_version), (&id, 2));
        let want = (!deleted).then_some(Presence::NotHere);
        assert_eq!((rows[0].presence, rows[0].head_deleted), (want, deleted));
    }
}

/// This machine's store, opened a second time, to make the rows that an earlier rondun left.
fn rows_of(m: &Machine) -> rusqlite::Connection {
    let db = m.folders.data().join(store::FILE_NAME);
    rusqlite::Connection::open(db).unwrap()
}

/// As a rondun before 0.2.21 left a big file that was left behind, deleted by the team and saved here
/// again: the row is based on the new file's first version, and its newest is one of the older file,
/// which the team never had for this one.
#[tokio::test]
async fn a_big_file_that_knows_a_version_of_an_older_one_takes_the_teams() {
    for saved in [false, true] {
        let fake = FakeServer::start().await;
        let (ana, team, project) = team(&fake).await;
        let mut m = Machine::of(&fake, &ana, &team, &project).await;
        fake.save_big_file(&ana, &project, "a.mp4", &big(22), 0);
        m.pass().await;
        assert_eq!(m.row("a.mp4").presence, Some(Presence::Here));
        rows_of(&m)
            .execute_batch(
                "UPDATE project_files SET head_version = 4, head_sha256 = 'older',
                   fetch_failed = 'gone', fetch_failed_version = 4;",
            )
            .unwrap();
        if saved {
            fake.save_big_file(&ana, &project, "a.mp4", &big(23), 1);
        }
        m.store.reset_cursor(&m.project).unwrap();
        let r = m.pass().await;
        let fetched = usize::from(saved);
        assert_eq!((r.sent, r.fetched, r.left), (0, fetched, 0), "{r:?}");
        let (version, seed) = if saved { (2, 23) } else { (1, 22) };
        assert!(m.read("a.mp4").as_deref() == Some(big(seed).as_slice()));
        let row = m.row("a.mp4");
        assert_eq!((row.base_version, row.head_version), (version, version));
        assert_eq!((row.sync, row.fetch_failed), (FileSync::Synced, None));
    }
}

/// The file that the team made anew at `a.bin`, as long as it is not deleted.
fn made_anew(fake: &FakeServer, project: &ProjectId) -> Option<testkit::server::ServerFile> {
    let mut all = fake.project_files(project).into_iter();
    all.find(|f| f.path == "a.bin" && f.state == FileState::Live)
}

/// A small file left behind, which became a big one at the team in its version `versions`. This
/// machine knows as many versions of the older one as there are `texts`.
async fn small_and_big_at_the_team(
    fake: &FakeServer,
    texts: &[&[u8]],
    versions: i64,
) -> (Machine, ProjectId) {
    let (ana, team, project) = team(fake).await;
    let mut m = Machine::of(fake, &ana, &team, &project).await;
    for text in texts {
        m.put("a.bin", text);
        m.pass().await;
    }
    let mut other = Machine::of(fake, &ana, &team, &project).await;
    other.pass().await;
    let older = on_server(fake, &project, "a.bin").unwrap().id;
    for one in [&m, &other] {
        rows_of(one)
            .execute_batch(
                "PRAGMA foreign_keys = OFF;
                 UPDATE project_files SET id = 'own';
                 UPDATE project_file_versions SET file_id = 'own';",
            )
            .unwrap();
    }
    assert_eq!(fake.delete_project_file(&ana, &older).0, 200);
    // What is saved at the other one makes a new file at the team, whose versions start at 1.
    for n in 1..versions {
        other.put("a.bin", format!("saved again {n}").as_bytes());
        other.pass().await;
    }
    other.put("a.bin", &big(24));
    other.pass().await;
    let there = made_anew(fake, &project).unwrap();
    assert_eq!((there.id.as_str(), there.version), ("own", versions));
    m.store.reset_cursor(&m.project).unwrap();
    (m, project)
}

/// The same with a small file: the big one takes its place.
#[tokio::test]
async fn a_small_file_left_behind_gives_way_to_a_big_one() {
    let fake = FakeServer::start().await;
    let (mut m, _) = small_and_big_at_the_team(&fake, &[b"one", b"two!"], 2).await;
    let r = m.pass().await;
    assert_eq!((r.sent, r.fetched, r.left), (0, 1, 0), "{r:?}");
    assert!(m.read("a.bin").as_deref() == Some(big(24).as_slice()));
    let row = m.row("a.bin");
    assert_eq!((row.base_version, row.head_version), (2, 2));
    assert_eq!(row.presence, Some(Presence::Here));
}

/// The same, and the store can't be written at some step of it, as when the program ends there. A
/// file missing here would read as one that a person deleted, and the team would take that: it has
/// the number of its newest. Its file stays, and is here once the store can be written. When the big
/// one is the team's first version, the text that was here is a copy beside it.
#[tokio::test]
async fn a_repair_cut_short_deletes_nothing_of_the_teams() {
    for (texts, copies) in [(&[&b"one"[..], b"two!"][..], 0), (&[b"one"], 1)] {
        for step in ["base_version", "head_version", "disk", "presence"] {
            let versions = texts.len() as i64;
            let why = format!("{versions} versions, {step}");
            let fake = FakeServer::start().await;
            let (mut m, project) = small_and_big_at_the_team(&fake, texts, versions).await;
            let db = rows_of(&m);
            db.execute_batch(&format!(
                "CREATE TRIGGER full BEFORE UPDATE OF {step} ON project_files
                 BEGIN SELECT RAISE(ABORT, 'the disk is full'); END;"
            ))
            .unwrap();
            m.pass().await;
            db.execute_batch("DROP TRIGGER full;").unwrap();
            for _ in 0..3 {
                m.pass().await;
            }
            let there = made_anew(&fake, &project).expect(&why);
            assert_eq!(there.version, versions, "{why}");
            assert!(
                m.read("a.bin").as_deref() == Some(big(24).as_slice()),
                "{why}"
            );
            let row = m.row("a.bin");
            assert_eq!(row.base_version, there.version, "{why}");
            assert_eq!(row.sync, FileSync::Synced, "{why}");
            let all = fake.project_files(&project);
            let beside = all.iter().filter(|f| f.conflict_of.is_some());
            let beside: Vec<_> = beside.map(|f| f.content.as_deref()).collect();
            assert_eq!(beside, vec![Some(&b"one"[..]); copies], "{why}");
        }
    }
}

/// The same, and a person saved something in the small one before this machine heard of the big one.
/// The server refuses that: the team never had the version it is written on. It is a copy beside the
/// big one, and the project goes on.
#[tokio::test]
async fn an_edit_of_a_small_file_left_behind_is_a_copy_beside_the_big_one() {
    let fake = FakeServer::start().await;
    let texts = [&b"one"[..], b"two!", b"three"];
    let (mut m, project) = small_and_big_at_the_team(&fake, &texts, 2).await;
    m.put("a.bin", b"what a person wrote");
    for _ in 0..3 {
        let r = m.pass().await;
        assert!(r.stopped.is_none() && r.failed.is_none(), "{r:?}");
    }
    assert_eq!(made_anew(&fake, &project).unwrap().version, 2);
    assert!(m.read("a.bin").as_deref() == Some(big(24).as_slice()));
    let row = m.row("a.bin");
    assert_eq!((row.base_version, row.head_version), (2, 2));
    assert_eq!(
        (row.sync, row.presence),
        (FileSync::Synced, Some(Presence::Here))
    );
    let all = fake.project_files(&project);
    let beside = all.iter().filter(|f| f.conflict_of.is_some());
    let beside: Vec<_> = beside.map(|f| f.content.as_deref()).collect();
    assert_eq!(beside, [Some(&b"what a person wrote"[..])]);
}

/// The team's first version is big, and a person removes the small one before its copy is made. The
/// big one comes then: nobody removed that.
#[tokio::test]
async fn a_small_file_left_behind_and_removed_lets_the_big_one_come() {
    let fake = FakeServer::start().await;
    let (mut m, project) = small_and_big_at_the_team(&fake, &[b"one"], 1).await;
    m.pass().await;
    assert_eq!(m.read("a.bin").as_deref(), Some(&b"one"[..]));
    std::fs::remove_file(m.folder().join("a.bin")).unwrap();
    for _ in 0..2 {
        m.pass().await;
    }
    assert_eq!(made_anew(&fake, &project).unwrap().version, 1);
    assert!(m.read("a.bin").as_deref() == Some(big(24).as_slice()));
    assert_eq!(m.row("a.bin").presence, Some(Presence::Here));
}

/// A person removes a big file here while a teammate saves a newer version of it. The team's stays,
/// and comes here as a file does that this machine never had: by itself up to the setting. Also when
/// the team's server didn't take the delete at first, and this machine heard of the newer version
/// meanwhile, or when the answer to the delete was lost, and the file saved again after it.
#[tokio::test]
async fn a_big_file_removed_here_that_the_team_saved_again_comes_back() {
    for (by_itself, first) in [
        (true, "taken"),
        (false, "taken"),
        (true, "busy"),
        (false, "busy"),
        (true, "lost"),
        (false, "lost"),
    ] {
        let fake = FakeServer::start().await;
        let (ana, team, project) = team(&fake).await;
        let mut m = Machine::of(&fake, &ana, &team, &project).await;
        fake.save_big_file(&ana, &project, "a.mp4", &big(25), 0);
        m.pass().await;
        assert!(m.read("a.mp4").is_some());
        if !by_itself {
            let s = m.store.files_settings().unwrap();
            let least = rules::project_presence::FETCH_UP_TO_MIN;
            m.store.change_files_settings(s.version, least).unwrap();
        }
        std::fs::remove_file(m.folder().join("a.mp4")).unwrap();
        let mut seen = 1;
        if first == "lost" {
            fake.lose_answer_once("project_file_delete");
            m.pass().await;
            seen = 2;
        }
        fake.save_big_file(&ana, &project, "a.mp4", &big(26), seen);
        if first == "busy" {
            let busy = rules::Refusal::new(rules::Code::Unavailable);
            fake.refuse_once("project_file_delete", busy);
            m.pass().await;
            let row = m.row("a.mp4");
            assert!(row.write_id.is_some() && row.head_version == 2, "{row:?}");
        }
        for _ in 0..2 {
            m.pass().await;
        }
        let row = m.row("a.mp4");
        let why = format!("by itself {by_itself}, the delete {first}: {row:?}");
        let versions = (row.base_version, row.head_version);
        assert_eq!(versions, (seen + 1, seen + 1), "{why}");
        assert_eq!(row.sync, FileSync::Synced);
        if !by_itself {
            let there = (row.presence, row.on_disk);
            assert_eq!(there, (Some(Presence::NotHere), false), "{why}");
            m.store.get_asked(&row.id).unwrap();
            m.pass().await;
        }
        assert_eq!(m.row("a.mp4").presence, Some(Presence::Here), "{why}");
        assert!(m.read("a.mp4").as_deref() == Some(big(26).as_slice()));
        let again = m.pass().await;
        assert_eq!((again.sent, again.fetched, again.left), (0, 0, 0));
    }
}

/// An earlier rondun left such a file as one that is here, with nothing in the folder. It comes when
/// the team's list is read again.
#[tokio::test]
async fn a_big_file_said_to_be_here_that_is_not_comes_back() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    fake.save_big_file(&ana, &project, "a.mp4", &big(27), 0);
    m.pass().await;
    std::fs::remove_file(m.folder().join("a.mp4")).unwrap();
    rows_of(&m)
        .execute_batch(
            "UPDATE project_files SET disk = 'gone', disk_sha256 = NULL, disk_size = NULL,
               disk_mtime_ns = NULL, base_version = 0, base_sha256 = NULL;",
        )
        .unwrap();
    let row = m.row("a.mp4");
    assert_eq!(
        (row.presence, row.sync),
        (Some(Presence::Here), FileSync::Synced)
    );
    m.store.reset_cursor(&m.project).unwrap();
    m.pass().await;
    assert!(m.read("a.mp4").as_deref() == Some(big(27).as_slice()));
}

/// A PNG of `w` × `h`.
fn png(w: u32, h: u32) -> Vec<u8> {
    let img = image::RgbImage::from_fn(w, h, |x, y| image::Rgb([x as u8, y as u8, 90]));
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(img)
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

#[tokio::test]
async fn a_pictures_previews_are_made_and_sent_and_a_broken_one_says_so() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass().await;
    m.put("shots/home.png", &png(400, 300));
    let mut broken = png(64, 64);
    broken.truncate(100);
    m.put("shots/broken.png", &broken);
    let r = m.pass().await;
    assert_eq!(r.stopped, None, "{r:?}");
    let home = on_server(&fake, &project, "shots/home.png").unwrap().id;
    let (kind, media, facts, state) = fake.file_meta(&home).unwrap();
    assert_eq!((kind, media.as_str()), (FileKind::Picture, "image/png"));
    assert_eq!(state, PreviewState::Ready);
    let facts = facts.expect("its size was sent");
    assert_eq!((facts.width, facts.height), (Some(400), Some(300)));
    let large = fake.file_preview(&home, PreviewSize::Large).unwrap();
    assert_eq!(&large[..3], &[0xff, 0xd8, 0xff]);
    assert!(fake.file_preview(&home, PreviewSize::Small).is_some());
    let b = on_server(&fake, &project, "shots/broken.png").unwrap().id;
    assert_eq!(fake.file_meta(&b).unwrap().3, PreviewState::Failed);
    // Not tried again by every pass.
    let before = fake.count("project_file_previews_commit");
    m.pass().await;
    assert_eq!(fake.count("project_file_previews_commit"), before);
}

/// The local socket and the MCP server of a machine, on the same store file.
struct Socket {
    local: std::sync::Arc<local_core::stored::StoreLocal>,
    routes: local_core::local_routes::LocalRoutes,
}

impl Socket {
    fn of(m: &Machine) -> Socket {
        let local = std::sync::Arc::new(local_core::stored::StoreLocal::new(
            open_store(&m.folders),
            local_core::daemon::system_now,
        ));
        local.keep_files_in(m.folders.clone());
        let routes = local_core::local_routes::LocalRoutes {
            setup: Err("no settings files in this test".into()),
            facts: local.clone(),
            now: local_core::daemon::system_now,
        };
        Socket { local, routes }
    }

    fn ask(&self, name: &str, params: &[&str], body: Option<Value>) -> (u16, Value) {
        let r = api::routes::route(name).unwrap();
        let path = api::routes::fill(r.path, params);
        let a = self
            .routes
            .answer(&local_core::local::ApiCall {
                method: r.method,
                path: &path,
                body: body.as_ref(),
                surface: rules::actions::Surface::App,
            })
            .expect("a local route");
        (a.status, a.body)
    }

    /// A session of an agent in a repository whose project is `project`; its handle.
    fn session(&self, project: &str) -> String {
        let event = store::Event {
            root_key: "path:/work/shop".into(),
            repository_name: "shop".into(),
            agent: api::Word(rules::session::Agent::ClaudeCode),
            external_id: "c1".into(),
            parent_id: None,
            event: api::Word(rules::session::HookEvent::Start),
            reason: None,
            attended: None,
            at: local_core::daemon::system_now().0,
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
        self.local
            .try_with(|s, now| {
                let session = s.apply_event(&event, now).unwrap().session.unwrap();
                let own = s.project_of(&session.repository_id).unwrap();
                s.set_repository_project(
                    &session.repository_id,
                    project,
                    own.as_ref().map(|p| p.id.as_str()),
                )
                .unwrap();
                session.handle
            })
            .unwrap()
    }

    fn mcp(&self) -> local_core::mcp::Mcp<'_, local_core::stored::StoreLocal> {
        local_core::mcp::Mcp {
            api: &*self.local,
            now: local_core::daemon::system_now,
            new_id,
            folder: None,
        }
    }

    fn tool(&self, tool: &str, args: Value) -> Value {
        let (status, body) = self.mcp().call(tool, args).unwrap();
        assert_eq!(status, 200, "{tool}: {body}");
        body
    }
}

fn file_in<'a>(files: &'a Value, path: &str) -> &'a Value {
    files
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["path"] == path)
        .unwrap_or_else(|| panic!("{path} is listed: {files}"))
}

#[tokio::test]
async fn the_socket_gets_frees_cancels_and_puts_big_files_and_keeps_the_setting() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let bo = fake.add_person("bo");
    fake.add_member(&team, &bo, rules::people::Role::Member);
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass().await;
    let socket = Socket::of(&m);
    let p = m.project.clone();
    let mut answered = Vec::new();

    // The setting: read, refused with an old version, changed.
    let (status, body) = socket.ask("local_files_settings", &[], None);
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body["fetch_up_to"],
        rules::project_presence::FETCH_UP_TO_DEFAULT
    );
    assert_eq!(
        body["fetch_up_to_min"],
        rules::project_presence::FETCH_UP_TO_MIN
    );
    let version = body["version"].as_i64().unwrap();
    answered.push("local_files_settings");
    let change = |seen: i64| {
        socket.ask(
            "local_files_settings_change",
            &[],
            Some(json!({"seen_version": seen, "fetch_up_to": rules::project_presence::FETCH_UP_TO_MIN})),
        )
    };
    assert_eq!(change(version + 7).0, 409);
    let (status, body) = change(version);
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body["fetch_up_to"],
        rules::project_presence::FETCH_UP_TO_MIN
    );
    answered.push("local_files_settings_change");

    // A teammate's big file: not here, listed and counted.
    let bytes = big(30);
    fake.save_big_file(&bo, &project, "media/a.mp4", &bytes, 0);
    m.pass().await;
    let (status, body) = socket.ask("local_project_files", &[&p], None);
    assert_eq!(status, 200, "{body}");
    let a = file_in(&body["files"], "media/a.mp4");
    assert_eq!(a["stored"]["place"], "bucket");
    assert_eq!(a["stored"]["presence"], "not_here");
    let get = a["stored"]["actions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["action"] == "get")
        .expect("get is offered");
    assert_eq!(get["allowed"], true);
    let id = a["id"].as_str().unwrap().to_owned();
    let (_, body) = socket.ask("local_projects", &[], None);
    let shop = body["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["project"]["id"] == p.as_str())
        .unwrap();
    assert_eq!(shop["counts"]["not_here"], 1);

    // Get, then Cancel before the core fetched it.
    let (status, body) = socket.ask("local_project_file_get", &[&p, &id], None);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["stored"]["presence"], "coming");
    answered.push("local_project_file_get");
    let (status, body) = socket.ask("local_project_file_cancel", &[&p, &id], None);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["stored"]["presence"], "not_here");
    answered.push("local_project_file_cancel");
    // Get again, and the next pass fetches it.
    socket.ask("local_project_file_get", &[&p, &id], None);
    m.pass().await;
    assert!(m.read("media/a.mp4").as_deref() == Some(bytes.as_slice()));
    // Free: out of the folder; the team keeps it.
    let (status, body) = socket.ask("local_project_file_free", &[&p, &id], None);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["stored"]["presence"], "not_here");
    assert_eq!(m.read("media/a.mp4"), None);
    answered.push("local_project_file_free");

    // Put: a big file from elsewhere on the machine, copied as it is, never kept in the blob
    // folder, and sent by the next pass.
    let elsewhere = Temp::new();
    let from = elsewhere.0.join("cut.mp4");
    let cut = big(31);
    std::fs::write(&from, &cut).unwrap();
    let (status, body) = socket.ask(
        "local_project_file_put",
        &[&p],
        Some(json!({"from": from.to_string_lossy(), "path": "media/cut.mp4"})),
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["stored"]["place"], "bucket");
    assert_eq!(body["seen"], sha256_hex(&cut));
    answered.push("local_project_file_put");
    assert!(m.read("media/cut.mp4").as_deref() == Some(cut.as_slice()));
    assert!(!Blobs::new(&m.folders).has(&sha256_hex(&cut)));
    // A path that has a file needs what the person saw: the file not here is seen by its
    // version's SHA-256.
    let over = |seen: Option<String>| {
        socket.ask(
            "local_project_file_put",
            &[&p],
            Some(json!({"from": from.to_string_lossy(), "path": "media/a.mp4", "seen": seen})),
        )
    };
    assert_eq!(over(None).0, 409);
    let (status, body) = over(Some(sha256_hex(&bytes)));
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["stored"]["presence"], "here");
    // A small file is written as any write.
    std::fs::write(elsewhere.0.join("n.md"), "note").unwrap();
    let (status, body) = socket.ask(
        "local_project_file_put",
        &[&p],
        Some(json!({"from": elsewhere.0.join("n.md").to_string_lossy(), "path": "n.md"})),
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["stored"]["place"], "database");
    let r = m.pass().await;
    assert_eq!((&r.stopped, r.sent), (&None, 3), "{r:?}");
    assert!(
        on_server(&fake, &project, "media/cut.mp4")
            .unwrap()
            .content
            .as_deref()
            == Some(cut.as_slice())
    );
    assert!(
        on_server(&fake, &project, "media/a.mp4")
            .unwrap()
            .content
            .as_deref()
            == Some(cut.as_slice())
    );

    let (status, body) = socket.ask("local_transfers", &[], None);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["transfers"], json!([]));
    answered.push("local_transfers");

    let mut all = api::routes::LOCAL_BIG_FILE_ROUTES.to_vec();
    all.sort_unstable();
    answered.sort_unstable();
    assert_eq!(answered, all);
}

/// A picture of noise: its PNG is over 1 MiB.
fn noise_png() -> Vec<u8> {
    let mut x: u32 = 7;
    let img = image::RgbImage::from_fn(700, 700, |_, _| {
        x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let b = x.to_le_bytes();
        image::Rgb([b[1], b[2], b[3]])
    });
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(img)
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    let out = out.into_inner();
    assert!(out.len() > MAX_FILE_BYTES);
    out
}

fn jpeg(w: u32, h: u32) -> Vec<u8> {
    let img = image::RgbImage::from_fn(w, h, |x, _| image::Rgb([x as u8, 40, 200]));
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(img)
        .write_to(&mut out, image::ImageFormat::Jpeg)
        .unwrap();
    out.into_inner()
}

#[tokio::test]
async fn a_look_at_a_picture_changed_since_the_scan_shows_it_and_keeps_nothing_under_the_old_bytes()
{
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass().await;
    let wide = png(400, 300);
    m.put("shots/a.png", &wide);
    m.pass().await;
    let old = sha256_hex(&wide);
    let cached = local_core::files::previews::cache_path(&m.folders, &old, PreviewSize::Large);
    let _ = std::fs::remove_file(&cached);
    // Changed after the scan, before any pass reads it again: now taller than wide.
    m.put("shots/a.png", &png(300, 400));
    let socket = Socket::of(&m);
    let h = socket.session(&m.project);
    let look = socket
        .mcp()
        .look(json!({"session": h, "path": "shots/a.png"}))
        .unwrap();
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(look["content"][1]["data"].as_str().unwrap())
        .unwrap();
    let shown = image::load_from_memory(&bytes).unwrap();
    assert!(shown.height() > shown.width(), "the picture as it is now");
    assert!(!cached.exists(), "nothing kept under the scanned bytes");
}

#[tokio::test]
async fn the_agent_tools_list_read_look_at_and_get_big_files() {
    use base64::Engine as _;
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let bo = fake.add_person("bo");
    fake.add_member(&team, &bo, rules::people::Role::Member);
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass().await;
    let s = m.store.files_settings().unwrap();
    m.store
        .change_files_settings(s.version, rules::project_presence::FETCH_UP_TO_MIN)
        .unwrap();
    // Two of Bo's big files, not here; the picture's previews are ready on the server.
    let clip = big(32);
    fake.save_big_file(&bo, &project, "media/clip.mp4", &clip, 0);
    fake.save_big_file(&bo, &project, "shots/wide.png", &noise_png(), 0);
    let wide = on_server(&fake, &project, "shots/wide.png").unwrap().id;
    let large = jpeg(64, 64);
    fake.set_file_previews(&wide, &large, &jpeg(16, 16));
    // And a picture of this machine's.
    m.put("shots/home.png", &png(400, 300));
    let r = m.pass().await;
    assert_eq!(r.stopped, None, "{r:?}");
    let socket = Socket::of(&m);
    let h = socket.session(&m.project);

    // The list shows what each is and whether it is here.
    let list = socket.tool("sync_files_list", json!({"session": h}));
    let c = file_in(&list["files"], "media/clip.mp4");
    assert_eq!(c["stored"]["presence"], "not_here");
    assert_eq!(c["size"], clip.len());
    assert_eq!(c["seen"], sha256_hex(&clip));
    let w = file_in(&list["files"], "shots/wide.png");
    assert_eq!(w["stored"]["kind"], "picture");
    assert_eq!(w["stored"]["media_type"], "image/png");
    // Its large preview was fetched into the cache by the pass.
    let preview = w["stored"]["preview_path"]
        .as_str()
        .expect("a preview here");
    assert!(std::fs::read(preview).unwrap() == large);
    let home = file_in(&list["files"], "shots/home.png");
    assert_eq!(home["stored"]["kind"], "picture");
    assert!(home["stored"].get("presence").is_none(), "in the database");

    // Read: what a file that isn't text is, not an error.
    let read = socket.tool(
        "sync_file_read",
        json!({"session": h, "path": "shots/wide.png"}),
    );
    assert_eq!(read["text"], "");
    assert_eq!(read["not_text"]["kind"], "picture");
    let line = read["not_text"]["line"].as_str().unwrap();
    assert!(
        line.starts_with("This file isn't text: Picture, image/png,"),
        "{line}"
    );
    let read = socket.tool(
        "sync_file_read",
        json!({"session": h, "path": "shots/home.png"}),
    );
    assert_eq!(
        read["not_text"]["line"],
        format!(
            "This file isn't text: Picture, image/png, 400 × 300 pixels, {}. Use sync_file_look to see it.",
            rules::project_file::size_words(png(400, 300).len() as i64)
        )
    );

    // Look: the preview as an MCP image block, after the JSON as text.
    let request = json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {
        "name": "sync_file_look", "arguments": {"session": h, "path": "shots/wide.png"}}});
    let reply = socket
        .mcp()
        .handle_line(&request.to_string())
        .expect("an answer");
    // The bytes the server writes on standard output (keys in the order serde_json keeps).
    let sent = serde_json::to_string(&reply).unwrap();
    let data = base64::engine::general_purpose::STANDARD.encode(&large);
    let block = format!(r#"{{"data":"{data}","mimeType":"image/jpeg","type":"image"}}"#);
    assert!(sent.contains(&block), "{sent}");
    assert_eq!(
        reply["result"]["content"][1],
        json!({"type": "image", "data": data, "mimeType": "image/jpeg"})
    );
    assert_eq!(reply["result"]["isError"], false);
    assert_eq!(reply["result"]["content"][0]["type"], "text");
    let look = &reply["result"]["structuredContent"];
    assert_eq!(look["image"]["bytes"], large.len());
    assert_eq!(look["image"]["size"], "large");
    // A picture here: its preview is made here (or was, by the pass), never asked of anyone.
    let reply = socket
        .mcp()
        .handle_line(
            &json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {
                "name": "sync_file_look",
                "arguments": {"session": h, "path": "shots/home.png", "size": "small"}}})
            .to_string(),
        )
        .unwrap();
    let image = &reply["result"]["content"][1];
    assert_eq!(image["mimeType"], "image/jpeg");
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(image["data"].as_str().unwrap())
        .unwrap();
    assert_eq!(&bytes[..3], &[0xff, 0xd8, 0xff]);
    assert_eq!(
        reply["result"]["structuredContent"]["line"],
        format!(
            "Picture, image/png, 400 × 300 pixels, {}.",
            rules::project_file::size_words(png(400, 300).len() as i64)
        )
    );
    // A file with no preview: the line only.
    let look = socket
        .mcp()
        .look(json!({"session": h, "path": "media/clip.mp4"}))
        .unwrap();
    assert_eq!(look["content"].as_array().unwrap().len(), 1);

    // Get: coming until the core fetched it, then its full path.
    let got = socket.tool(
        "sync_file_get",
        json!({"session": h, "path": "media/clip.mp4"}),
    );
    assert_eq!(got["file"]["stored"]["presence"], "coming");
    assert!(got.get("disk_path").is_none());
    m.pass().await;
    let got = socket.tool(
        "sync_file_get",
        json!({"session": h, "path": "media/clip.mp4"}),
    );
    let at = got["disk_path"].as_str().expect("here now");
    assert!(std::fs::read(at).unwrap() == clip);
    assert_eq!(got["file"]["stored"]["presence"], "here");
}

#[tokio::test]
async fn a_put_never_replaces_a_big_file_whose_changes_are_not_sent() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass().await;
    m.put("a.bin", &big(40));
    m.pass().await;
    // Changed here, not sent yet: its bytes are only in the folder.
    let mut mine = big(40);
    mine[5] ^= 1;
    m.put("a.bin", &mine);
    let socket = Socket::of(&m);
    let elsewhere = Temp::new();
    let from = elsewhere.0.join("b.bin");
    std::fs::write(&from, big(41)).unwrap();
    let (status, body) = socket.ask(
        "local_project_file_put",
        &[&m.project],
        Some(json!({"from": from.to_string_lossy(), "path": "a.bin", "seen": sha256_hex(&mine)})),
    );
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["error"]["message"], local_core::files::put::BIG_UNSENT);
    assert!(
        m.read("a.bin") == Some(mine.clone()),
        "the file stays as it is"
    );
    // Once sent, it is replaced.
    m.pass().await;
    let (status, body) = socket.ask(
        "local_project_file_put",
        &[&m.project],
        Some(json!({"from": from.to_string_lossy(), "path": "a.bin", "seen": sha256_hex(&mine)})),
    );
    assert_eq!(status, 200, "{body}");
    assert!(m.read("a.bin") == Some(big(41)));
}

/// The conflict copy the server made of a file, by its original's path.
fn copy_of(fake: &FakeServer, project: &ProjectId, path: &str) -> testkit::server::ServerFile {
    let of = on_server(fake, project, path).expect("the original").id;
    fake.project_files(project)
        .into_iter()
        .find(|f| f.conflict_of.as_ref() == Some(&of))
        .expect("a conflict copy")
}

#[tokio::test]
async fn an_edit_moved_aside_for_a_big_version_is_sent_once_and_the_team_keeps_two_files() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let bo = fake.add_person("bo");
    fake.add_member(&team, &bo, rules::people::Role::Member);
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass().await;
    m.put("plan.md", b"first");
    m.pass().await;
    let theirs = big(52);
    fake.save_big_file(&bo, &project, "plan.md", &theirs, 1);
    let uploads = fake.uploads().len();
    // An edit here that the scan hasn't taken yet: it is moved aside before the big version.
    std::fs::write(m.folder().join("plan.md"), b"mine").unwrap();
    // Passes come one after another, before the files written by the first have settled;
    // then once they have.
    for n in 0..5 {
        let r = m.pass().await;
        assert_eq!(r.failed, None, "{r:?}");
        if n == 2 {
            for f in std::fs::read_dir(m.folder()).unwrap().flatten() {
                if f.path().is_file() {
                    settle(&f.path());
                }
            }
        }
    }
    assert!(m.read("plan.md").as_deref() == Some(theirs.as_slice()));
    let mut live: Vec<(String, i64)> = fake
        .project_files(&project)
        .into_iter()
        .map(|f| (f.path, f.version))
        .collect();
    live.sort();
    assert_eq!(live.len(), 2, "{live:?}");
    assert_eq!(
        fake.uploads().len(),
        uploads,
        "nothing big was sent from here"
    );
    let copy = live.iter().find(|(p, _)| p != "plan.md").unwrap();
    assert_eq!(m.read(&copy.0).as_deref(), Some(&b"mine"[..]));
}

#[tokio::test]
async fn a_small_edit_against_a_big_head_keeps_both_and_the_project_goes_on() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let bo = fake.add_person("bo");
    fake.add_member(&team, &bo, rules::people::Role::Member);
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass().await;
    m.put("notes.md", b"one");
    m.pass().await;
    // Bo saves a big version on version 1; here the file was edited on version 1 too.
    let theirs = big(50);
    let (status, body) = fake.save_big_file(&bo, &project, "notes.md", &theirs, 1);
    assert_eq!(status, 200, "{body}");
    m.put("notes.md", b"mine");
    let r = m.pass().await;
    assert_eq!((&r.failed, r.conflicts), (&None, 1), "{r:?}");
    let copy = copy_of(&fake, &project, "notes.md");
    assert_eq!(m.read(&copy.path).as_deref(), Some(&b"mine"[..]));
    // The team's newest is in the bucket: it follows the presence rules (here, by itself).
    let r = m.pass().await;
    assert_eq!(r.failed, None, "{r:?}");
    assert!(m.read("notes.md").as_deref() == Some(theirs.as_slice()));
    let row = m.row("notes.md");
    assert_eq!(
        (row.sync, row.presence),
        (FileSync::Synced, Some(Presence::Here))
    );
    assert_eq!(m.row(&copy.path).sync, FileSync::Synced);
    let again = m.pass().await;
    assert_eq!(
        (again.sent, again.changed, &again.failed),
        (0, 0, &None),
        "{again:?}"
    );
}

#[tokio::test]
async fn a_personal_small_edit_against_a_big_head_not_fetched_by_itself_keeps_both() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass().await;
    let s = m.store.files_settings().unwrap();
    m.store
        .change_files_settings(s.version, rules::project_presence::FETCH_UP_TO_MIN)
        .unwrap();
    m.put("personal/plans/p.md", b"one");
    m.pass().await;
    // Ana's other machine saves a big version of her own file.
    let theirs = big(51);
    let (status, body) = fake.save_big_file(&ana, &project, "personal/plans/p.md", &theirs, 1);
    assert_eq!(status, 200, "{body}");
    m.put("personal/plans/p.md", b"mine");
    let r = m.pass().await;
    assert_eq!((&r.failed, r.conflicts), (&None, 1), "{r:?}");
    let copy = copy_of(&fake, &project, "personal/plans/p.md");
    assert!(copy.path.starts_with("personal/"), "{}", copy.path);
    assert_eq!(m.read(&copy.path).as_deref(), Some(&b"mine"[..]));
    // Over this machine's setting: not here, and never taken for a delete.
    let r = m.pass().await;
    assert_eq!((&r.failed, r.sent), (&None, 0), "{r:?}");
    let row = m.row("personal/plans/p.md");
    assert_eq!(
        (row.sync, row.presence, row.on_disk),
        (FileSync::Synced, Some(Presence::NotHere), false)
    );
    assert_eq!(m.read("personal/plans/p.md"), None);
    assert_eq!(fake.count("project_file_delete"), 0);
}

#[tokio::test]
async fn a_big_edit_against_a_small_head_keeps_both_even_when_the_head_waits() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let bo = fake.add_person("bo");
    fake.add_member(&team, &bo, rules::people::Role::Member);
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass().await;
    m.put("a.bin", &big(52));
    m.pass().await;
    // Bo saves a small version; here the big file was edited on version 1.
    let (status, body) = fake.save_project_file(&bo, &project, "a.bin", b"small now", 1);
    assert_eq!(status, 200, "{body}");
    let mut mine = big(52);
    mine[3] ^= 1;
    m.put("a.bin", &mine);
    m.put("other.md", b"goes on");
    // The team server doesn't give the head's bytes this time: only this file waits.
    fake.refuse_once(
        "project_file",
        rules::Refusal::with_message(rules::Code::Unavailable, "Not now."),
    );
    let r = m.pass().await;
    assert_eq!(r.failed, None, "{r:?}");
    assert!(on_server(&fake, &project, "other.md").is_some());
    let r = m.pass().await;
    assert_eq!((&r.failed, r.conflicts), (&None, 1), "{r:?}");
    let copy = copy_of(&fake, &project, "a.bin");
    assert!(m.read(&copy.path).as_deref() == Some(mine.as_slice()));
    assert_eq!(m.read("a.bin").as_deref(), Some(&b"small now"[..]));
    let again = m.pass().await;
    assert_eq!(
        (again.sent, again.changed, &again.failed),
        (0, 0, &None),
        "{again:?}"
    );
}

#[tokio::test]
async fn a_version_no_longer_kept_is_not_asked_for_again_and_again() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let bo = fake.add_person("bo");
    fake.add_member(&team, &bo, rules::people::Role::Member);
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass().await;
    let s = m.store.files_settings().unwrap();
    m.store
        .change_files_settings(s.version, rules::project_presence::FETCH_UP_TO_MIN)
        .unwrap();
    fake.save_big_file(&bo, &project, "a.mp4", &big(60), 0);
    m.pass().await;
    let id = m.row("a.mp4").id;
    // Asked for; the team server answers that the version is gone.
    m.store.get_asked(&id).unwrap();
    fake.refuse_once(
        "project_file_link",
        rules::Refusal::with_message(rules::Code::Expired, "This version is no longer kept."),
    );
    let r = m.pass().await;
    assert_eq!(r.failed, None, "{r:?}");
    assert_eq!(m.row("a.mp4").presence, Some(Presence::NotHere));
    m.pass().await;
    assert_eq!(fake.count("project_file_link"), 1, "not asked again");
    assert!(fake.bucket_requests().is_empty());
}

/// Every file at the top of the folder whose name starts with `stem` and isn't `stem` itself:
/// the copies moved aside.
fn aside_of(m: &mut Machine, name: &str) -> Vec<String> {
    let stem = name.split('.').next().unwrap().to_owned();
    std::fs::read_dir(m.folder())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(&stem) && n != name && !n.ends_with(".part"))
        .collect()
}

#[tokio::test]
async fn a_big_change_held_read_only_is_moved_aside_never_overwritten() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let bo = fake.add_person("bo");
    fake.add_member(&team, &bo, rules::people::Role::Member);
    fake.save_project_file(&bo, &project, "a.bin", b"team a", 0);
    fake.save_project_file(&bo, &project, "b.bin", b"team b", 0);
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    let read_only = |pull: bool| PassOptions {
        read_only: true,
        push: false,
        pull,
        ..sandbox()
    };
    m.pass_with(&read_only(true)).await;
    assert_eq!(m.read("a.bin").as_deref(), Some(&b"team a"[..]));
    // The agent writes big files over both anyway.
    let (a, b) = (big(61), big(62));
    m.put("a.bin", &a);
    m.put("b.bin", &b);
    m.pass_with(&read_only(false)).await;
    // The team saves a small version of one and deletes the other.
    fake.save_project_file(&bo, &project, "a.bin", b"team a 2", 1);
    let b_id = on_server(&fake, &project, "b.bin").unwrap().id;
    fake.delete_project_file(&bo, &b_id);
    let r = m.pass_with(&read_only(true)).await;
    assert_eq!(r.failed, None, "{r:?}");
    assert_eq!(m.read("a.bin").as_deref(), Some(&b"team a 2"[..]));
    assert_eq!(m.read("b.bin"), None);
    for (name, bytes) in [("a.bin", &a), ("b.bin", &b)] {
        let aside = aside_of(&mut m, name);
        assert_eq!(aside.len(), 1, "{name}: {aside:?}");
        assert!(
            m.read(&aside[0]).as_deref() == Some(bytes.as_slice()),
            "{name}"
        );
    }
}

#[tokio::test]
async fn a_small_change_held_read_only_is_moved_aside_when_the_file_became_big() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let bo = fake.add_person("bo");
    fake.add_member(&team, &bo, rules::people::Role::Member);
    fake.save_project_file(&bo, &project, "a.md", b"team a", 0);
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    let read_only = |pull: bool, asked: Option<&str>| PassOptions {
        read_only: true,
        push: false,
        pull,
        asked: asked.map(str::to_owned),
        ..sandbox()
    };
    m.pass_with(&read_only(true, None)).await;
    assert_eq!(m.read("a.md").as_deref(), Some(&b"team a"[..]));
    // The agent writes over it anyway; the team saves a version over 1 MiB.
    m.put("a.md", b"mine");
    m.pass_with(&read_only(false, None)).await;
    fake.save_big_file(&bo, &project, "a.md", &big(63), 1);
    // Not fetched by itself in a sandbox: the change stays where it is.
    let r = m.pass_with(&read_only(true, None)).await;
    assert_eq!(r.failed, None, "{r:?}");
    assert_eq!(m.read("a.md").as_deref(), Some(&b"mine"[..]));
    assert!(aside_of(&mut m, "a.md").is_empty());
    // Asked for: the team's version comes, and the change is moved aside first.
    let r = m.pass_with(&read_only(true, Some("a.md"))).await;
    assert_eq!(r.failed, None, "{r:?}");
    assert!(m.read("a.md").as_deref() == Some(big(63).as_slice()));
    let aside = aside_of(&mut m, "a.md");
    assert_eq!(aside.len(), 1, "{aside:?}");
    assert_eq!(m.read(&aside[0]).as_deref(), Some(&b"mine"[..]));
}

#[tokio::test]
async fn previews_refused_as_not_allowed_are_not_tried_again_for_that_version() {
    let fake = FakeServer::start().await;
    let (ana, team, project) = team(&fake).await;
    let mut m = Machine::of(&fake, &ana, &team, &project).await;
    m.pass().await;
    m.put("p.png", &png(64, 64));
    fake.refuse_once(
        "project_file_previews",
        rules::Refusal::with_message(
            rules::Code::NotAllowed,
            "A shortcut is read only. Write in this repository's project.",
        ),
    );
    let r = m.pass().await;
    assert_eq!(r.failed, None, "{r:?}");
    m.pass().await;
    m.pass().await;
    assert_eq!(fake.count("project_file_previews"), 1, "not asked again");
    assert_eq!(fake.count("project_file_previews_commit"), 0);
}
