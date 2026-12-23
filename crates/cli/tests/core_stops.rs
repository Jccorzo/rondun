//! `rondun core` stops when it is asked to while a file it reads doesn't open: the desktop app
//! stops it that way after an update, and starts the new version once the old one is gone.

use platform::CoreStop;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use store::Store;

/// How long the desktop app waits for the core to stop.
const APP_WAITS: Duration = Duration::from_secs(10);

/// The core and its folders; both are gone at the end, whatever happened.
struct Running {
    core: Child,
    root: PathBuf,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.core.kill();
        let _ = self.core.wait();
        let _ = std::fs::remove_dir_all(&self.root);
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
    // Short: the core's socket is in it.
    let id = &store::new_id()[..8];
    let root = std::env::temp_dir().join(format!("as-stop-{id}"));
    let checkout = root.join("shop");
    std::fs::create_dir_all(&checkout).unwrap();
    run("git", &["init", "-q"], &checkout);
    let vars = platform::Vars {
        rondun_home: Some(root.join("as")),
        user_id: Some("test".into()),
        ..platform::Vars::default()
    };
    let folders = platform::Folders::resolve(platform::Os::current(), &vars).unwrap();
    folders.create().unwrap();
    let now = local_core::daemon::system_now();
    {
        let mut store = Store::open(&folders.data().join(store::FILE_NAME)).unwrap();
        let spec = store::RepositorySpec {
            root_key: format!("path:{}", checkout.display()),
            name: "shop".into(),
        };
        let repository = store.ensure_repository(&spec, now).unwrap();
        local_core::files::mirror::sync_checkout_for_repository(
            &mut store,
            &folders,
            &repository.id,
            &checkout,
            now,
        )
        .expect("the repository's files are mirrored");
    }
    // What the last pass wrote about them is a pipe now, which nobody writes to.
    let state = checkout.join(".rondun/files/.mirror-state/shop.json");
    std::fs::remove_file(&state).unwrap();
    run("mkfifo", &[&state.to_string_lossy()], &checkout);

    let mut running = Running {
        core: Command::new(env!("CARGO_BIN_EXE_rondun"))
            .arg("core")
            .env("HOME", root.join("home"))
            .env("RONDUN_HOME", root.join("as"))
            .env("RONDUN_SECRETS", "file")
            .env("RONDUN_SERVER", "http://127.0.0.1:9")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
        root,
    };
    let lock = folders.core_lock();
    let started = Instant::now();
    while std::fs::read_to_string(&lock).map_or(true, |s| s.trim().is_empty()) {
        assert!(started.elapsed() < APP_WAITS, "the core starts");
        std::thread::sleep(Duration::from_millis(50));
    }
    // Its first round over the files starts at once, and waits for the pipe.
    std::thread::sleep(Duration::from_secs(2));
    assert!(running.core.try_wait().unwrap().is_none(), "it runs");

    let stop = platform::stop_core(&folders, APP_WAITS).unwrap();
    assert_eq!(stop, CoreStop::Stopped);
    // The lock is free: a new core can start. The old process ends soon after.
    let asked = Instant::now();
    while running.core.try_wait().unwrap().is_none() {
        assert!(asked.elapsed() < APP_WAITS, "the old process ends");
        std::thread::sleep(Duration::from_millis(50));
    }
}
