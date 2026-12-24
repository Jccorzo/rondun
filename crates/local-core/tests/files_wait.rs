//! A file whose open doesn't come back: a named pipe nobody writes to, a disk that doesn't
//! answer, a system that waits for the person to allow the folder. The core waits for that file
//! alone: what is sent and the other projects go on. Not on Windows, whose folders hold no pipes.

use api::MachineId;
use local_core::daemon::system_now;
use local_core::memory::MemoryLocal;
use local_core::net::{NetConfig, Server, http_client};
use local_core::run::{Core, FilesCtx};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};
use store::Store;
use testkit::server::{FakeServer, new_id};
use tokio::runtime::Runtime;

/// Long enough for a loaded machine, and short beside a wait that never ends.
const SOON: Duration = Duration::from_secs(20);

/// A temporary folder, removed at the end.
struct Temp(PathBuf);

impl Temp {
    fn new() -> Temp {
        let p = std::env::temp_dir().join(format!("as-files-wait-{}", new_id()));
        std::fs::create_dir_all(&p).unwrap();
        Temp(p)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A file that can't be opened for reading until this is dropped.
struct NeverOpens(PathBuf);

impl NeverOpens {
    fn at(path: PathBuf) -> NeverOpens {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let made = Command::new("mkfifo").arg(&path).status().unwrap();
        assert!(made.success());
        NeverOpens(path)
    }
}

impl Drop for NeverOpens {
    fn drop(&mut self) {
        // With both ends here, whoever waits to open it gets it, and reads its end at once.
        let both = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&self.0);
        let _ = std::fs::remove_file(&self.0);
        std::thread::sleep(Duration::from_millis(100));
        drop(both);
    }
}

/// A machine with two projects: `shop`, whose repository has a file that never opens, and
/// `team notes`, a plain folder. A round takes them by name: `shop` first.
struct Place {
    never: Option<NeverOpens>,
    folders: platform::Folders,
    stuck: String,
    notes: String,
    _home: Temp,
}

impl Place {
    fn new() -> Place {
        let home = Temp::new();
        let vars = platform::Vars {
            rondun_home: Some(home.0.join("rondun")),
            user_id: Some("test".into()),
            ..platform::Vars::default()
        };
        let folders = platform::Folders::resolve(platform::Os::current(), &vars).unwrap();
        folders.create().unwrap();
        let checkout = home.0.join("shop");
        std::fs::create_dir_all(&checkout).unwrap();
        let git = Command::new("git")
            .args(["init", "-q"])
            .current_dir(&checkout)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .status()
            .unwrap();
        assert!(git.success());
        let mut store = open_store(&folders);
        let repository = store
            .ensure_repository(
                &store::RepositorySpec {
                    root_key: format!("path:{}", checkout.display()),
                    name: "shop".into(),
                },
                system_now(),
            )
            .unwrap();
        let stuck = local_core::files::project_of_repository(
            &mut store,
            &folders,
            &repository.id,
            system_now(),
        )
        .unwrap();
        let notes = store
            .create_project(&new_id(), "team notes", "team-notes")
            .unwrap();
        let order: Vec<String> = store
            .projects()
            .unwrap()
            .into_iter()
            .map(|p| p.id)
            .collect();
        assert_eq!(order.first(), Some(&stuck.id), "the stuck one comes first");
        // One pass as any other, which leaves both folders and what they agree on.
        local_core::files::mirror::sync_checkout_for_repository(
            &mut store,
            &folders,
            &repository.id,
            &checkout,
            system_now(),
        )
        .expect("the repository's files are mirrored");
        let state = local_core::files::mirror::workspace_project_dir(&checkout, ".mirror-state")
            .join(format!("{}.json", stuck.folder));
        std::fs::remove_file(&state).unwrap();
        Place {
            never: Some(NeverOpens::at(state)),
            folders,
            stuck: stuck.id,
            notes: notes.id,
            _home: home,
        }
    }

    fn notes(&self) -> PathBuf {
        self.folders.projects().join("team-notes")
    }
}

fn open_store(folders: &platform::Folders) -> Store {
    Store::open(&folders.data().join(store::FILE_NAME)).unwrap()
}

/// Makes a file look settled: one that changed a moment ago waits for the next pass.
fn settle(path: &Path) {
    let old = std::time::SystemTime::now() - Duration::from_secs(60);
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(old)
        .unwrap();
}

/// Waits until `check` holds, at most [`SOON`]; says whether it did. On the test's own thread:
/// a file that blocks one of the core's threads can stop the clock of the whole runtime.
fn soon(mut check: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + SOON;
    while Instant::now() < end {
        if check() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    check()
}

/// The threads the core runs on, as `rondun core` makes them.
fn runtime() -> Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

#[test]
fn what_is_sent_goes_on_while_a_file_never_opens() {
    if platform::Os::current() == platform::Os::Windows {
        return;
    }
    let mut place = Place::new();
    let runtime = runtime();
    let fake = runtime.block_on(FakeServer::start());
    let ana = fake.add_person("Ana");
    let team = fake.add_team(&ana);
    let machine = MachineId::new(new_id());
    let token = fake.add_machine(&ana, &machine, "mac");
    let local = Arc::new(MemoryLocal::new(machine));
    let repo = local.add_repository("github:1001", "shop");
    local.start_join(&repo, &team, &[]).unwrap();
    let http = http_client(&NetConfig::default()).unwrap();
    let server = Server::new(http, &fake.url, Some(token));
    let core = Core::new(
        local.clone(),
        Box::new(move || Ok(Some(server.clone()))),
        system_now,
    );
    let files = FilesCtx::new(open_store(&place.folders), place.folders.clone());
    let _ = core.files.set(files);

    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let sync = runtime.spawn(core.clone().sync_loop(async {
        let _ = stop_rx.await;
    }));
    // The first round is over: from here on, only a later one can send.
    let health = core.health.subscribe();
    let first = soon(|| health.borrow().rounds >= 1);
    local.start_session(&repo, system_now());
    core.poke.notify_one();
    let sent = soon(|| local.pending_count() == 0);
    // Told to stop, it stops, with the file still not open.
    let _ = stop_tx.send(());
    let stopped = soon(|| sync.is_finished());
    // Released before the asserts: a thread that still waits would keep the test from ending.
    place.never.take();
    runtime.shutdown_timeout(SOON);
    assert!(first, "the first round ends");
    assert!(sent, "a session started after it reaches the server");
    assert!(stopped, "the loop stops when it is told to");
}

#[test]
fn the_other_projects_files_go_on_while_one_waits_and_it_goes_on_when_it_can() {
    if platform::Os::current() == platform::Os::Windows {
        return;
    }
    let mut place = Place::new();
    let runtime = runtime();
    let local = Arc::new(MemoryLocal::new(MachineId::new(new_id())));
    let core = Core::new(local, Box::new(|| Ok(None)), system_now);
    let _ = core.files.set(
        FilesCtx::new(open_store(&place.folders), place.folders.clone())
            .waiting_at_most(Duration::from_millis(300)),
    );
    let mut changed = core.files_changed.subscribe();
    let mut heard = Vec::new();

    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let sync = runtime.spawn(core.clone().sync_loop(async {
        let _ = stop_rx.await;
    }));
    let mut hears = |project: &str| {
        soon(|| {
            core.poke.notify_one();
            heard.extend(std::iter::from_fn(|| changed.try_recv().ok()));
            heard.iter().any(|p| p.as_str() == project)
        })
    };
    if soon(|| place.notes().join(".rondun-project").is_file()) {
        std::fs::write(place.notes().join("a.md"), b"one").unwrap();
        settle(&place.notes().join("a.md"));
    }
    let other = hears(&place.notes);
    // The file opens: the project that waited has its pass too.
    place.never.take();
    let folder = place.folders.projects().join("shop");
    std::fs::write(folder.join("b.md"), b"two").unwrap();
    settle(&folder.join("b.md"));
    let own = hears(&place.stuck);
    let _ = stop_tx.send(());
    let stopped = soon(|| sync.is_finished());
    runtime.shutdown_timeout(SOON);
    assert!(other, "the other project's file is seen: {heard:?}");
    assert!(own, "the project that waited goes on: {heard:?}");
    assert!(stopped, "the loop stops when it is told to");
}

/// The start of a Claude Code session in `folder`.
fn start(folder: &Path, name: &str) -> store::Event {
    store::Event {
        root_key: format!("path:{}", folder.display()),
        repository_name: name.into(),
        agent: api::Word(rules::session::Agent::ClaudeCode),
        external_id: format!("c-{name}"),
        parent_id: None,
        event: api::Word(rules::session::HookEvent::Start),
        reason: None,
        attended: None,
        at: system_now().0,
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
        folder: Some(folder.to_string_lossy().into_owned()),
        limit_resets_at: None,
        tool: None,
    }
}

/// A Claude Code session that starts in `folder`.
fn started(local: &local_core::stored::StoreLocal, folder: &Path, name: &str) -> store::SessionRow {
    let start = start(folder, name);
    let applied = local.with(|s, now| s.apply_event(&start, now)).unwrap();
    applied.session.unwrap()
}

/// Saves a plan for `session`; returns its file.
fn saved_plan(
    place: &Place,
    local: &local_core::stored::StoreLocal,
    session: &store::SessionRow,
) -> PathBuf {
    let plan = "# Shop\n\n- [ ] one\n";
    let plan = local
        .with(|s, now| {
            local_core::files::save_session_plan(s, &place.folders, &session.id, plan, now)
        })
        .unwrap();
    let plan = plan.expect("the plan is saved");
    let project = local
        .with(|s, _| s.project_of(&session.repository_id))
        .unwrap()
        .unwrap();
    local_core::files::folder_of(&place.folders, &project).join(&plan.path)
}

/// The lists the desktop app asks for again and again read files of a checkout or a plan. The store
/// is let go before: this one is in memory, with one connection for everybody.
#[test]
fn no_list_holds_the_store_while_it_reads_files() {
    if platform::Os::current() == platform::Os::Windows {
        return;
    }
    use local_core::local::{ApiCall, LocalApi};
    use local_core::local_routes::MachineFacts;
    let mut place = Place::new();
    place.never.take();
    let shop = place._home.0.join("shop");
    let local = local_core::stored::StoreLocal::new(Store::open_in_memory().unwrap(), system_now);
    local.keep_files_in(place.folders.clone());
    let session = started(&local, &shop, "shop");
    let plan = saved_plan(&place, &local, &session);
    std::fs::remove_file(&plan).unwrap();
    // The person went on in another conversation. Its links name the first one by its plan.
    let next = store::Event {
        external_id: "c-next".into(),
        event: api::Word(rules::session::HookEvent::Prompt),
        seq: 2,
        prompt: Some("Go on".into()),
        ..start(&shop, "shop")
    };
    let next = local.with(|s, now| s.apply_event(&next, now)).unwrap();
    let next = next.session.unwrap();
    std::fs::create_dir_all(shop.join(settings_writer::cloud::INSTALL_PATH)).unwrap();
    let files = [plan, shop.join(".claude/settings.json")];

    let board = api::routes::fill(
        api::routes::route("board").unwrap().path,
        &[api::LOCAL_TEAM, &session.repository_id],
    );
    let own = |name: &str| api::routes::route(name).unwrap().path.to_owned();
    let of_session = |name: &str| api::routes::fill(&own(name), &[&session.id]);
    for path in [
        own("local_repositories"),
        own("local_projects"),
        own("local_plans"),
        own("local_sessions_summary"),
        of_session("local_session_plan"),
        api::routes::fill(&own("local_session_links"), &[&next.id]),
        own("local_link_decide"),
        board,
    ] {
        let never = files.clone().map(NeverOpens::at);
        let (waits, list) = std::sync::mpsc::channel();
        let (listing, asked) = (local.clone(), path.clone());
        let linked = serde_json::json!({
            "from": session.id, "to": next.id, "stopped_at": session.worked_at.0,
            "decision": "linked",
        });
        let lister = std::thread::spawn(move || {
            let decides = asked == api::routes::route("local_link_decide").unwrap().path;
            let call = ApiCall {
                method: if decides {
                    api::routes::Method::Post
                } else {
                    api::routes::Method::Get
                },
                path: &asked,
                body: decides.then_some(&linked),
                surface: rules::actions::Surface::App,
            };
            let name = api::routes::find(call.method, &asked).unwrap().route.name;
            let status = match name {
                "local_repositories" => listing.repositories().map(|_| 200).unwrap_or(500),
                "local_projects" => listing.project_route(&call).unwrap().status,
                "board" => listing.answer(&call).unwrap().status,
                _ => listing.session_route(&call).unwrap().status,
            };
            let _ = waits.send(status);
        });
        let early = list.recv_timeout(Duration::from_millis(300));
        let (done, other) = std::sync::mpsc::channel();
        let sending = local.clone();
        let sender = std::thread::spawn(move || {
            let _ = done.send(sending.with(|s, now| s.repositories(now)).unwrap().len());
        });
        let other = other.recv_timeout(Duration::from_secs(5));
        drop(never);
        let listed = list.recv_timeout(SOON);
        lister.join().unwrap();
        sender.join().unwrap();
        assert!(early.is_err(), "{path} waits for the file: {early:?}");
        assert_eq!(other, Ok(1), "{path}: the store answers others");
        assert_eq!(listed, Ok(200), "{path} comes once the file opens");
    }
}

/// The desktop app's list of repositories reads each one's settings files.
#[test]
fn a_repository_list_that_waits_for_a_file_does_not_hold_the_store() {
    if platform::Os::current() == platform::Os::Windows {
        return;
    }
    use local_core::local_routes::MachineFacts;
    let place = Place::new();
    let shop = place._home.0.join("shop");
    std::fs::create_dir_all(shop.join(".rondun/cloud")).unwrap();
    let install = shop.join(settings_writer::cloud::INSTALL_PATH);
    std::fs::create_dir_all(install.parent().unwrap()).unwrap();
    std::fs::write(install, "").unwrap();
    let never = NeverOpens::at(shop.join(".claude/settings.json"));
    let local = local_core::stored::StoreLocal::new(open_store(&place.folders), system_now);
    let (waits, list) = std::sync::mpsc::channel();
    let listing = local.clone();
    let lister = std::thread::spawn(move || {
        let _ = waits.send(listing.repositories().map(|all| all.len()));
    });
    std::thread::sleep(Duration::from_millis(300));
    assert!(list.try_recv().is_err(), "the list waits for the file");
    // Someone else needs the store meanwhile, as the sending does.
    let (done, other) = std::sync::mpsc::channel();
    let sending = local.clone();
    let sender = std::thread::spawn(move || {
        let _ = done.send(sending.with(|s, now| s.repositories(now)).unwrap().len());
    });
    let other = other.recv_timeout(SOON);
    drop(never);
    let listed = list.recv_timeout(SOON);
    lister.join().unwrap();
    sender.join().unwrap();
    assert_eq!(other, Ok(1), "the store answers others");
    assert_eq!(listed, Ok(Ok(1)), "the list comes once the file opens");
}

/// The app asks for the board of every repository at once. All are answered, whatever their
/// number, and one whose plan never opens is late alone.
#[test]
fn many_boards_at_once_are_all_answered() {
    if platform::Os::current() == platform::Os::Windows {
        return;
    }
    use api::socket::{Hello, SocketMessage, SocketRequest};
    use local_core::works::{Waits, Works};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    const MANY: usize = 200;
    let mut place = Place::new();
    place.never.take();
    let shop = place._home.0.join("shop");
    let local = local_core::stored::StoreLocal::new(open_store(&place.folders), system_now);
    local.keep_files_in(place.folders.clone());
    let session = started(&local, &shop, "shop");
    let plan = saved_plan(&place, &local, &session);
    let mut repositories = vec![session.repository_id.clone()];
    for n in 1..MANY {
        let folder = place._home.0.join(format!("r{n}"));
        repositories.push(started(&local, &folder, &format!("r{n}")).repository_id);
    }

    let rt = Runtime::new().unwrap();
    for stuck in [false, true] {
        let never = stuck.then(|| {
            std::fs::remove_file(&plan).unwrap();
            NeverOpens::at(plan.clone())
        });
        let waits = Waits {
            answer: if stuck {
                Duration::from_secs(8)
            } else {
                SOON * 3
            },
            ..Waits::default()
        };
        let statuses = rt.block_on(async {
            let (client, core_end) = tokio::io::duplex(1 << 20);
            let (_events, heard) = tokio::sync::broadcast::channel(1);
            tokio::spawn(local_core::socket::serve(
                core_end,
                local_core::socket::Connection {
                    api: std::sync::Arc::new(local.clone()),
                    server: None,
                    source: None,
                    events: heard,
                    now: system_now,
                    poke: None,
                    routes: None,
                    files: None,
                    me: None,
                    works: Arc::new(Works::with_waits(waits)),
                },
            ));
            let (r, mut w) = tokio::io::split(client);
            let mut lines = BufReader::new(r).lines();
            let hello = Hello {
                client_version: api::Version::this(),
                client: "app".into(),
            };
            let mut all = serde_json::to_string(&hello).unwrap() + "\n";
            for (id, repository) in repositories.iter().enumerate() {
                let ask = SocketRequest {
                    id: id as u64,
                    method: api::routes::Method::Get,
                    path: api::routes::fill(
                        api::routes::route("board").unwrap().path,
                        &[api::LOCAL_TEAM, repository],
                    ),
                    body: None,
                };
                all += &(serde_json::to_string(&ask).unwrap() + "\n");
            }
            w.write_all(all.as_bytes()).await.unwrap();
            lines.next_line().await.unwrap();
            let mut statuses = std::collections::BTreeMap::new();
            while statuses.len() < MANY {
                let line = tokio::time::timeout(SOON * 3, lines.next_line()).await;
                let line = line.expect("an answer").unwrap().unwrap();
                if let SocketMessage::Answer(a) = serde_json::from_str(&line).unwrap() {
                    statuses.insert(a.id, a.status);
                }
            }
            statuses
        });
        drop(never);
        let refused: Vec<u64> = statuses
            .iter()
            .filter(|(_, status)| **status != 200)
            .map(|(id, _)| *id)
            .collect();
        let expected: &[u64] = if stuck { &[0] } else { &[] };
        assert_eq!(refused, expected, "stuck: {stuck}");
    }
}

/// A person makes a project for a repository, and a file in its checkout never opens. The answer
/// doesn't wait for the copies there: without one, the person would make the project again. Asked
/// again it is the same project.
#[test]
fn a_new_project_is_answered_before_its_copies_are_made() {
    if platform::Os::current() == platform::Os::Windows {
        return;
    }
    let place = Place::new();
    let mut store = open_store(&place.folders);
    let repository = store.project_repositories(&place.stuck).unwrap().remove(0);
    let state = place._home.0.join("shop");
    let state = local_core::files::mirror::workspace_project_dir(&state, ".mirror-state");
    let never = NeverOpens::at(state.join("fresh.json"));
    let set = api::project::RepositoryProjectSet {
        project: api::ProjectId::new(new_id()),
        name: Some("fresh".into()),
        seen: Some(api::ProjectId::new(&place.stuck)),
    };
    let ask = || {
        let (folders, repository, set) = (place.folders.clone(), repository.clone(), set.clone());
        let asked = std::thread::spawn(move || {
            local_core::files::views::repository_project(
                &mut open_store(&folders),
                &folders,
                &repository,
                &set,
                rules::actions::Surface::App,
            )
        });
        soon(|| asked.is_finished()).then(|| asked.join().unwrap().unwrap())
    };
    let (first, again) = (ask(), ask());
    drop(never);
    let (first, again) = (first.expect("an answer"), again.expect("an answer"));
    assert_eq!(first.project.name, "fresh");
    assert_eq!(first.project.id, again.project.id);
    assert_eq!(store.projects().unwrap().len(), 3);
}
