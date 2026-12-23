//! `rondun core` stops when it is asked to while a file it reads doesn't open, or the team server
//! doesn't answer: the desktop app stops it that way after an update, and starts the new version
//! once the old one is gone.

use platform::CoreStop;
use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use store::Store;

/// How long the desktop app waits for the core to stop.
const APP_WAITS: Duration = Duration::from_secs(10);

/// How long a loaded machine may take to start the core and reach what the test waits for.
const REACHED: Duration = Duration::from_secs(60);

/// A core with folders of its own; all is gone at the end, whatever happened.
struct Place {
    root: PathBuf,
    folders: platform::Folders,
    children: Vec<Child>,
}

impl Drop for Place {
    fn drop(&mut self) {
        for child in &mut self.children {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Place {
    fn new() -> Place {
        // Short: the core's socket is in it.
        let id = &store::new_id()[..8];
        let root = std::env::temp_dir().join(format!("as-stop-{id}"));
        let vars = platform::Vars {
            rondun_home: Some(root.join("as")),
            user_id: Some("test".into()),
            ..platform::Vars::default()
        };
        let folders = platform::Folders::resolve(platform::Os::current(), &vars).unwrap();
        folders.create().unwrap();
        Place {
            root,
            folders,
            children: Vec::new(),
        }
    }

    /// Starts `rondun core`; its place in `children`.
    fn start(&mut self, server: &str) -> usize {
        let core = Command::new(env!("CARGO_BIN_EXE_rondun"))
            .arg("core")
            .env("HOME", self.root.join("home"))
            .env("RONDUN_HOME", self.root.join("as"))
            .env("RONDUN_SECRETS", "file")
            .env("RONDUN_SERVER", server)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        self.children.push(core);
        self.children.len() - 1
    }

    /// Stops the core as the app does, and sees its process end.
    fn stop(&mut self, core: usize) {
        let core = &mut self.children[core];
        assert!(core.try_wait().unwrap().is_none(), "it runs");
        let stop = platform::stop_core(&self.folders, APP_WAITS).unwrap();
        assert_eq!(stop, CoreStop::Stopped);
        // The lock is free: a new core can start. The old process ends soon after.
        let asked = Instant::now();
        while core.try_wait().unwrap().is_none() {
            assert!(asked.elapsed() < APP_WAITS, "the old process ends");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

fn run(program: &str, args: &[&str], folder: &Path) {
    let done = Command::new(program)
        .args(args)
        .current_dir(folder)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .status()
        .unwrap();
    assert!(done.success(), "{program} {args:?}");
}

#[test]
fn the_core_stops_while_a_file_does_not_open() {
    // Windows has no such pipes in folders, and its core isn't stopped this way.
    if platform::Os::current() == platform::Os::Windows {
        return;
    }
    let mut place = Place::new();
    let checkout = place.root.join("shop");
    std::fs::create_dir_all(&checkout).unwrap();
    run("git", &["init", "-q"], &checkout);
    let now = local_core::daemon::system_now();
    {
        let mut store = Store::open(&place.folders.data().join(store::FILE_NAME)).unwrap();
        let spec = store::RepositorySpec {
            root_key: format!("path:{}", checkout.display()),
            name: "shop".into(),
        };
        let repository = store.ensure_repository(&spec, now).unwrap();
        local_core::files::mirror::sync_checkout_for_repository(
            &mut store,
            &place.folders,
            &repository.id,
            &checkout,
            now,
        )
        .expect("the repository's files are mirrored");
    }
    // What the last pass wrote about them is a pipe now.
    let state = checkout.join(".rondun/files/.mirror-state/shop.json");
    std::fs::remove_file(&state).unwrap();
    run("mkfifo", &[&state.to_string_lossy()], &checkout);
    // The other end of the pipe: it opens once the core opens this one, says so, and writes
    // nothing. The core's read never ends.
    let mut other_end = Command::new("sh")
        .args(["-c", "exec 3> \"$0\"; echo reached; exec sleep 600"])
        .arg(&state)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let said = BufReader::new(other_end.stdout.take().unwrap());
    place.children.push(other_end);

    let core = place.start("http://127.0.0.1:9");
    let (tell, reached) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tell.send(said.lines().next());
    });
    let reached = reached
        .recv_timeout(REACHED)
        .expect("the core reads the file");
    assert_eq!(reached.unwrap().unwrap(), "reached");
    place.stop(core);
}

/// A team server that takes the connection and never answers: a request waits 30 seconds for it,
/// longer than the app waits for the core.
#[test]
fn the_core_stops_while_the_server_does_not_answer() {
    if platform::Os::current() == platform::Os::Windows {
        return;
    }
    use platform::secrets::Secrets as _;
    let mut place = Place::new();
    platform::secrets::FileSecrets::new(place.folders.secrets())
        .set(local_core::signin::TOKEN_SECRET, "made-up-token")
        .unwrap();
    {
        // Something to send.
        let now = local_core::daemon::system_now();
        let mut store = Store::open(&place.folders.data().join(store::FILE_NAME)).unwrap();
        let spec = store::RepositorySpec {
            root_key: "github:1001".into(),
            name: "shop".into(),
        };
        store.ensure_repository(&spec, now).unwrap();
    }
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", silent.local_addr().unwrap());
    let (tell, reached) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut open = Vec::new();
        for connection in silent.incoming() {
            open.push(connection);
            let _ = tell.send(());
        }
    });
    let core = place.start(&address);
    reached
        .recv_timeout(REACHED)
        .expect("the core asks the server");
    place.stop(core);
}
