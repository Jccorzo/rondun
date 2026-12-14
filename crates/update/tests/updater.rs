//! The updater against a local HTTP stand-in, with keys made in the test: a good update, a bad
//! signature, a bad hash, a crash between steps, and two runs at once. The program is a file in
//! a temporary folder; nothing real is installed.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};

use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};
use rules::update::{Update, UpdateFailure};
use sha2::{Digest, Sha256};
use update::{Feed, ReleaseKey, Want, run};

/// Serves fixed files over plain HTTP/1.1 on 127.0.0.1, one thread per connection, and counts
/// the requests per path. While held, the first download of each file waits.
struct StandIn {
    base: String,
    files: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
    asked: Arc<Mutex<Vec<String>>>,
    held: Arc<(Mutex<bool>, Condvar)>,
}

impl StandIn {
    fn start() -> StandIn {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let files: Arc<Mutex<BTreeMap<String, Vec<u8>>>> = Arc::default();
        let asked: Arc<Mutex<Vec<String>>> = Arc::default();
        let held: Arc<(Mutex<bool>, Condvar)> = Arc::default();
        let (f, a, h) = (files.clone(), asked.clone(), held.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { return };
                let (f, a, h) = (f.clone(), a.clone(), h.clone());
                std::thread::spawn(move || serve(stream, &f, &a, &h));
            }
        });
        StandIn {
            base,
            files,
            asked,
            held,
        }
    }

    fn put(&self, path: &str, bytes: Vec<u8>) {
        self.files.lock().unwrap().insert(path.to_owned(), bytes);
    }

    fn times_asked(&self, path: &str) -> usize {
        self.asked
            .lock()
            .unwrap()
            .iter()
            .filter(|p| *p == path)
            .count()
    }

    fn hold(&self, on: bool) {
        let (lock, cv) = &*self.held;
        *lock.lock().unwrap() = on;
        cv.notify_all();
    }
}

fn serve(
    mut stream: std::net::TcpStream,
    files: &Mutex<BTreeMap<String, Vec<u8>>>,
    asked: &Mutex<Vec<String>>,
    held: &(Mutex<bool>, Condvar),
) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() {
        return;
    }
    let path = line.split(' ').nth(1).unwrap_or("/").to_owned();
    loop {
        let mut h = String::new();
        if reader.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
            break;
        }
    }
    let first = {
        let mut asked = asked.lock().unwrap();
        asked.push(path.clone());
        asked.iter().filter(|p| **p == path).count() == 1
    };
    // Only the first download of a file waits, so a test that goes wrong fails, never hangs.
    if first && path.starts_with("/files/") {
        let (lock, cv) = held;
        let _released = cv.wait_while(lock.lock().unwrap(), |held| *held).unwrap();
    }
    let body = files.lock().unwrap().get(&path).cloned();
    let head = match &body {
        Some(b) => format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            b.len()
        ),
        None => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into(),
    };
    let _ = stream.write_all(head.as_bytes());
    if let Some(b) = body {
        let _ = stream.write_all(&b);
    }
}

fn key() -> Ed25519KeyPair {
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
    Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

const TARGET: &str = "aarch64-apple-darwin";

/// A temporary folder with the program at version 0.1.0.
struct Home(PathBuf);

impl Home {
    fn new(name: &str) -> Home {
        let n = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("as-update-{name}-{}-{n}", std::process::id()));
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::write(dir.join("bin").join("rondun"), b"old program").unwrap();
        Home(dir)
    }

    fn at(program: &Path) -> Want {
        Want {
            program: "rondun".into(),
            target: TARGET.into(),
            current: "0.1.0".into(),
            path: program.to_owned(),
        }
    }

    fn program(&self) -> PathBuf {
        self.0.join("bin").join("rondun")
    }

    fn want(&self) -> Want {
        Home::at(&self.program())
    }

    /// The program folder's files, without the update lock (`.update.lock`), which stays.
    fn bin_files(&self) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(self.0.join("bin"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n != ".update.lock")
            .collect();
        v.sort();
        v
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// What the stand-in publishes for version 0.2.0.
struct Release<'a> {
    list_key: &'a Ed25519KeyPair,
    file_key: &'a Ed25519KeyPair,
    /// The file the list describes (its size and SHA-256).
    listed: &'a [u8],
    /// The bytes the file's signature covers.
    signed: &'a [u8],
    /// The bytes the stand-in sends.
    served: &'a [u8],
}

fn publish(s: &StandIn, r: Release) {
    let entry = serde_json::json!({
        "version": "0.2.0",
        "program": "rondun",
        "target": TARGET,
        "url": format!("{}/files/rondun-0.2.0", s.base),
        "size": r.listed.len(),
        "sha256": hex(&Sha256::digest(r.listed)),
        "signature": hex(r.file_key.sign(r.signed).as_ref()),
    });
    // Another system's build, which must not be picked.
    let other = serde_json::json!({
        "version": "9.0.0", "program": "rondun", "target": "x86_64-pc-windows-msvc",
        "url": format!("{}/files/other", s.base), "size": 1, "sha256": "00", "signature": "00",
    });
    let list = serde_json::to_vec(&serde_json::json!({ "versions": [other, entry] })).unwrap();
    s.put(
        "/download/versions.json.sig",
        hex(r.list_key.sign(&list).as_ref()).into_bytes(),
    );
    s.put("/download/versions.json", list);
    s.put("/files/rondun-0.2.0", r.served.to_vec());
}

fn good(s: &StandIn, k: &Ed25519KeyPair) {
    publish(
        s,
        Release {
            list_key: k,
            file_key: k,
            listed: b"new program",
            signed: b"new program",
            served: b"new program",
        },
    );
}

fn feed(s: &StandIn, k: &Ed25519KeyPair) -> Feed {
    Feed {
        list: format!("{}/download/versions.json", s.base),
        key: ReleaseKey::from_bytes(k.public_key().as_ref().try_into().unwrap()).unwrap(),
    }
}

fn states(feed: &Feed, want: &Want) -> Vec<Update> {
    let mut seen = Vec::new();
    run(feed, want, |u| seen.push(u.clone()));
    seen
}

fn replaced() -> Update {
    Update::Replaced {
        version: "0.2.0".into(),
    }
}

#[test]
fn a_signed_newer_version_replaces_the_program() {
    let s = StandIn::start();
    let k = key();
    good(&s, &k);
    let home = Home::new("good");
    let seen = states(&feed(&s, &k), &home.want());
    let v = || "0.2.0".to_owned();
    assert_eq!(
        seen,
        [
            Update::Checking,
            Update::Downloading { version: v() },
            Update::Downloaded { version: v() },
            Update::Verified { version: v() },
            replaced(),
        ]
    );
    assert_eq!(std::fs::read(home.program()).unwrap(), b"new program");
    assert_eq!(home.bin_files(), ["rondun"], "nothing left beside it");
    assert_eq!(s.times_asked("/files/other"), 0);
}

#[test]
fn a_bad_signature_is_refused_and_leaves_nothing() {
    let s = StandIn::start();
    let (ours, theirs) = (key(), key());
    // Our list, with the right hash, but the file is signed by another key.
    publish(
        &s,
        Release {
            list_key: &ours,
            file_key: &theirs,
            listed: b"new program",
            signed: b"new program",
            served: b"new program",
        },
    );
    let home = Home::new("sig");
    let seen = states(&feed(&s, &ours), &home.want());
    assert_eq!(seen.last(), Some(&Update::Failed(UpdateFailure::Signature)));
    assert_eq!(std::fs::read(home.program()).unwrap(), b"old program");
    assert_eq!(home.bin_files(), ["rondun"]);
}

#[test]
fn a_bad_hash_is_refused_and_leaves_nothing() {
    let s = StandIn::start();
    let k = key();
    // The server sends other bytes of the same length, signed by our key: only the list's
    // SHA-256 tells them apart.
    publish(
        &s,
        Release {
            list_key: &k,
            file_key: &k,
            listed: b"new program",
            signed: b"bad program",
            served: b"bad program",
        },
    );
    let home = Home::new("hash");
    let seen = states(&feed(&s, &k), &home.want());
    assert_eq!(seen.last(), Some(&Update::Failed(UpdateFailure::Hash)));
    assert_eq!(std::fs::read(home.program()).unwrap(), b"old program");
    assert_eq!(home.bin_files(), ["rondun"]);
}

#[test]
fn a_list_signed_by_another_key_is_not_read() {
    let s = StandIn::start();
    let (ours, theirs) = (key(), key());
    publish(
        &s,
        Release {
            list_key: &theirs,
            file_key: &ours,
            listed: b"new program",
            signed: b"new program",
            served: b"new program",
        },
    );
    let home = Home::new("list");
    let seen = states(&feed(&s, &ours), &home.want());
    assert!(
        matches!(seen.last(), Some(Update::Failed(UpdateFailure::List(_)))),
        "{seen:?}"
    );
    assert_eq!(
        s.times_asked("/files/rondun-0.2.0"),
        0,
        "nothing downloaded"
    );
    assert_eq!(std::fs::read(home.program()).unwrap(), b"old program");
}

#[test]
fn a_longer_download_than_listed_is_refused() {
    let s = StandIn::start();
    let k = key();
    publish(
        &s,
        Release {
            list_key: &k,
            file_key: &k,
            listed: b"new program",
            signed: b"new program",
            served: b"new program and more",
        },
    );
    let home = Home::new("long");
    let seen = states(&feed(&s, &k), &home.want());
    assert!(
        matches!(
            seen.last(),
            Some(Update::Failed(UpdateFailure::Download(_)))
        ),
        "{seen:?}"
    );
    assert_eq!(std::fs::read(home.program()).unwrap(), b"old program");
    assert_eq!(home.bin_files(), ["rondun"]);
}

#[test]
fn nothing_newer_downloads_nothing() {
    let s = StandIn::start();
    let k = key();
    good(&s, &k);
    let home = Home::new("same");
    let mut want = home.want();
    want.current = "0.2.0".into();
    let seen = states(&feed(&s, &k), &want);
    assert_eq!(seen, [Update::Checking, Update::Idle]);
    assert_eq!(s.times_asked("/files/rondun-0.2.0"), 0);
}

/// Two runs at once: the second finds the update lock taken and ends as busy without asking the
/// server anything; the first puts the new version in place, downloaded once.
#[test]
fn two_runs_at_once_update_once() {
    let s = StandIn::start();
    let k = key();
    good(&s, &k);
    let home = Home::new("two");
    let feed = feed(&s, &k);
    s.hold(true);
    let first = {
        let (feed, want) = (feed.clone(), home.want());
        let (tx, rx) = std::sync::mpsc::channel();
        let t = std::thread::spawn(move || {
            run(&feed, &want, |u| {
                if matches!(u, Update::Downloading { .. }) {
                    tx.send(()).unwrap();
                }
            })
        });
        // The first holds the lock and waits for its download.
        rx.recv().unwrap();
        t
    };
    let lists_before = s.times_asked("/download/versions.json");
    let second = states(&feed, &home.want());
    assert_eq!(second, [Update::Busy]);
    assert_eq!(s.times_asked("/download/versions.json"), lists_before);
    s.hold(false);
    assert_eq!(first.join().unwrap(), replaced());
    assert_eq!(s.times_asked("/files/rondun-0.2.0"), 1);
    assert_eq!(std::fs::read(home.program()).unwrap(), b"new program");
    assert_eq!(home.bin_files(), ["rondun"]);
}

/// The crash test's child: a run that ends its process as soon as it reaches the state named
/// in `UPDATE_TEST_CRASH`, as a crash would: nothing is cleaned up, no lock is let go by hand.
/// Without the variable it does nothing.
#[test]
fn crash_child() {
    let Ok(spec) = std::env::var("UPDATE_TEST_CRASH") else {
        return;
    };
    let parts: Vec<&str> = spec.splitn(4, '|').collect();
    let (at, list, key, program) = (parts[0], parts[1], parts[2], parts[3]);
    let feed = Feed {
        list: list.into(),
        key: ReleaseKey::from_hex(key).unwrap(),
    };
    run(&feed, &Home::at(Path::new(program)), |u| {
        let name = match u {
            Update::Checking => "checking",
            Update::Downloaded { .. } => "downloaded",
            Update::Verified { .. } => "verified",
            _ => "",
        };
        if name == at {
            std::process::exit(3);
        }
    });
    std::process::exit(4);
}

fn crash_at(at: &str, feed: &Feed, home: &Home) {
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["crash_child", "--exact", "--nocapture", "--test-threads=1"])
        .env(
            "UPDATE_TEST_CRASH",
            format!(
                "{at}|{}|{}|{}",
                feed.list,
                feed.key.to_hex(),
                home.program().display()
            ),
        )
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(3), "the child stopped at {at}");
}

/// A crash after each step: what it leaves on disk is finished by the next start, and the next
/// run updates.
#[test]
fn a_crash_between_steps_converges_at_the_next_start() {
    let s = StandIn::start();
    let k = key();
    good(&s, &k);
    let feed = feed(&s, &k);
    // (where it stops, the program after the next start)
    for (at, after_start) in [
        ("checking", &b"old program"[..]),
        ("downloaded", b"old program"),
        ("verified", b"new program"),
    ] {
        let home = Home::new(at);
        crash_at(at, &feed, &home);
        let left = home.bin_files();
        match at {
            "checking" => assert_eq!(left, ["rondun"], "{at}"),
            "downloaded" => assert!(
                left.iter().any(|f| f.starts_with("rondun.part-")),
                "{at}: {left:?}"
            ),
            _ => assert!(
                left.contains(&"rondun.new".to_owned())
                    && left.contains(&"update-0.2.0.stamp".to_owned()),
                "{at}: {left:?}"
            ),
        }
        // The next start: a hook, the app, or the command.
        platform::finish_update(&home.program()).unwrap();
        assert_eq!(std::fs::read(home.program()).unwrap(), after_start, "{at}");
        assert_eq!(home.bin_files(), ["rondun"], "{at}");
        // And a run after it ends with the new version.
        let seen = states(&feed, &home.want());
        assert_eq!(seen.last(), Some(&replaced()), "{at}");
        assert_eq!(std::fs::read(home.program()).unwrap(), b"new program");
        assert_eq!(home.bin_files(), ["rondun"], "{at}");
    }
}

/// The identity point, a key of order 1: under a plain ed25519 verify, R = identity and s = 0
/// check out for every message, so anyone can sign for it.
const SMALL_ORDER_KEY: [u8; 32] = {
    let mut k = [0; 32];
    k[0] = 1;
    k
};

fn forged() -> String {
    let mut sig = SMALL_ORDER_KEY.to_vec();
    sig.extend([0u8; 32]);
    hex(&sig)
}

/// A list and a file "signed" with the forgery: before, a plain verify under the small-order
/// key took both, and the forged program replaced the real one.
#[test]
fn a_forged_signature_under_a_small_order_key_is_refused() {
    let s = StandIn::start();
    let program = b"forged program";
    let entry = serde_json::json!({
        "version": "0.2.0", "program": "rondun", "target": TARGET,
        "url": format!("{}/files/rondun-0.2.0", s.base), "size": program.len(),
        "sha256": hex(&Sha256::digest(program)), "signature": forged(),
    });
    let list = serde_json::to_vec(&serde_json::json!({ "versions": [entry] })).unwrap();
    s.put("/download/versions.json.sig", forged().into_bytes());
    s.put("/download/versions.json", list);
    s.put("/files/rondun-0.2.0", program.to_vec());
    let home = Home::new("forged");

    // No feed can hold the small-order key, nor the placeholder.
    assert!(ReleaseKey::from_bytes(&SMALL_ORDER_KEY).is_err());
    assert!(ReleaseKey::from_bytes(&[0; 32]).is_err());
    // Under a real key, the forgery is not read and nothing is downloaded.
    let k = key();
    let seen = states(&feed(&s, &k), &home.want());
    assert!(
        matches!(seen.last(), Some(Update::Failed(UpdateFailure::List(_)))),
        "{seen:?}"
    );
    assert_eq!(s.times_asked("/files/rondun-0.2.0"), 0);
    assert_eq!(std::fs::read(home.program()).unwrap(), b"old program");
}

/// What release.yml publishes (`cargo xtask versions-list`, from `release::build_list`) is what
/// the updater reads: the two agree on the list, its address and both signatures.
#[test]
fn a_list_built_for_a_release_updates_the_program() {
    let s = StandIn::start();
    let seed = Sha256::digest(format!(
        "{}-{:?}",
        std::process::id(),
        std::time::SystemTime::now()
    ));
    let signer = release::ReleaseSigner::from_seed_hex(&hex(&seed)).unwrap();
    let files: Vec<(String, Vec<u8>)> = release::released_targets()
        .iter()
        .map(|t| {
            let name = release::program_file_name("rondun", t);
            (name, format!("rondun 0.2.0 for {t}").into_bytes())
        })
        .collect();
    let published = release::build_list(
        "0.2.0",
        &s.base,
        &release::released_targets(),
        &files,
        &signer,
    )
    .unwrap();
    for (name, bytes) in &files {
        s.put(&format!("/download/0.2.0/{name}"), bytes.clone());
    }
    s.put(
        "/download/versions.json.sig",
        published.signature.into_bytes(),
    );
    s.put("/download/versions.json", published.list);

    let home = Home::new("built");
    let feed = Feed {
        list: release::versions_url(&s.base).unwrap(),
        key: signer.key().unwrap(),
    };
    let seen = states(&feed, &home.want());
    assert_eq!(seen.last(), Some(&replaced()), "{seen:?}");
    assert_eq!(
        std::fs::read(home.program()).unwrap(),
        format!("rondun 0.2.0 for {TARGET}").into_bytes()
    );
}

/// release.yml writes the signature, then the list. A reader between the two sees the new
/// signature beside the old list; it reads both again once, and finds them matching.
#[test]
fn a_list_read_while_a_release_is_written_is_read_again() {
    let s = StandIn::start();
    let k = key();
    good(&s, &k);
    let new_list = s.files.lock().unwrap()["/download/versions.json"].clone();
    s.put("/download/versions.json", b"{\"versions\":[]}".to_vec());
    let writer = {
        let files = s.files.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            files
                .lock()
                .unwrap()
                .insert("/download/versions.json".into(), new_list);
        })
    };
    let home = Home::new("between");
    let seen = states(&feed(&s, &k), &home.want());
    writer.join().unwrap();
    assert_eq!(seen.last(), Some(&replaced()), "{seen:?}");
    assert_eq!(s.times_asked("/download/versions.json"), 2);
}

// ---- The command and the desktop app, from the same version ----

const APP_URL: &str = "/files/rondun.app-0.2.0.tar.gz";

/// A home with the command and `Applications/rondun.app`, both at 0.1.0.
struct AppHome {
    home: Home,
}

fn info_plist(version: &str) -> String {
    format!(
        "<?xml version=\"1.0\"?>\n<plist version=\"1.0\">\n<dict>\n  <key>CFBundleShortVersionString</key>\n  <string>{version}</string>\n</dict>\n</plist>\n"
    )
}

fn make_app(at: &Path, version: &str) {
    std::fs::create_dir_all(at.join("Contents").join("MacOS")).unwrap();
    std::fs::write(at.join("Contents").join("Info.plist"), info_plist(version)).unwrap();
    std::fs::write(
        at.join("Contents").join("MacOS").join("rondun-desktop"),
        format!("app {version}"),
    )
    .unwrap();
}

impl AppHome {
    fn new(name: &str) -> AppHome {
        let home = Home::new(name);
        make_app(&home.0.join("Applications").join("rondun.app"), "0.1.0");
        AppHome { home }
    }

    fn bundle(&self) -> PathBuf {
        self.home.0.join("Applications").join("rondun.app")
    }

    fn app(&self) -> update::AppWant {
        update::AppWant {
            target: TARGET.into(),
            current: "0.1.0".into(),
            bundle: self.bundle(),
        }
    }

    fn app_version(&self) -> String {
        platform::bundle_version(&self.bundle()).unwrap()
    }

    fn apps_files(&self) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(self.home.0.join("Applications"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    /// The next start of the app: the command's and the app's leftovers finished, under the lock.
    fn next_start(&self) {
        let held = platform::ProgramUpdate::try_begin(&self.home.program())
            .unwrap()
            .unwrap();
        platform::AppBundle::at(self.bundle())
            .finish(&held)
            .unwrap();
    }
}

/// A `.tar.gz` of `rondun.app` whose Info.plist says `version`.
fn app_archive(version: &str) -> Vec<u8> {
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let src = std::env::temp_dir().join(format!("as-app-src-{}-{n}", std::process::id()));
    make_app(&src.join("rondun.app"), version);
    let file = src.join("app.tar.gz");
    assert!(
        std::process::Command::new("tar")
            .arg("-czf")
            .arg(&file)
            .arg("-C")
            .arg(&src)
            .arg("rondun.app")
            .status()
            .unwrap()
            .success()
    );
    let bytes = std::fs::read(&file).unwrap();
    let _ = std::fs::remove_dir_all(&src);
    bytes
}

struct AppRelease<'a> {
    key: &'a Ed25519KeyPair,
    /// The key the app's archive is signed with.
    app_key: &'a Ed25519KeyPair,
    /// What the app's Info.plist says.
    app_says: &'a str,
    /// Whether the list has the app at 0.2.0 at all.
    with_app: bool,
}

/// Publishes the command and the app at 0.2.0 (and a command-only 0.3.0 when there is no app,
/// to show a version without the app is never picked for a Mac).
fn publish_both(s: &StandIn, r: AppRelease) {
    let program = b"new program".to_vec();
    let archive = app_archive(r.app_says);
    let entry = |program: &str, url: &str, bytes: &[u8], key: &Ed25519KeyPair, v: &str| {
        serde_json::json!({
            "version": v, "program": program, "target": TARGET,
            "url": format!("{}{url}", s.base), "size": bytes.len(),
            "sha256": hex(&Sha256::digest(bytes)),
            "signature": hex(key.sign(bytes).as_ref()),
        })
    };
    let mut versions = vec![entry(
        "rondun",
        "/files/rondun-0.2.0",
        &program,
        r.key,
        "0.2.0",
    )];
    if r.with_app {
        versions.push(entry("rondun.app", APP_URL, &archive, r.app_key, "0.2.0"));
    }
    versions.push(entry(
        "rondun",
        "/files/rondun-0.3.0",
        b"newer program",
        r.key,
        "0.3.0",
    ));
    let list = serde_json::to_vec(&serde_json::json!({ "versions": versions })).unwrap();
    s.put(
        "/download/versions.json.sig",
        hex(r.key.sign(&list).as_ref()).into_bytes(),
    );
    s.put("/download/versions.json", list);
    s.put("/files/rondun-0.2.0", program);
    s.put("/files/rondun-0.3.0", b"newer program".to_vec());
    s.put(APP_URL, archive);
}

fn both_states(feed: &Feed, h: &AppHome) -> Vec<Update> {
    let mut seen = Vec::new();
    update::run_both(feed, &h.home.want(), Some(&h.app()), |u| {
        seen.push(u.clone())
    });
    seen
}

#[test]
fn the_command_and_the_app_are_replaced_from_the_same_version() {
    let s = StandIn::start();
    let k = key();
    publish_both(
        &s,
        AppRelease {
            key: &k,
            app_key: &k,
            app_says: "0.2.0",
            with_app: true,
        },
    );
    let h = AppHome::new("both");
    let feed = feed(&s, &k);
    // The check says 0.2.0, not the command-only 0.3.0, and changes nothing.
    let offer = update::check(&feed, &h.home.want(), Some(&h.app()))
        .unwrap()
        .unwrap();
    assert_eq!(offer.version, "0.2.0");
    assert!(offer.command.is_some() && offer.app.is_some());
    assert_eq!(h.app_version(), "0.1.0");
    let seen = both_states(&feed, &h);
    let v = || "0.2.0".to_owned();
    assert_eq!(
        seen,
        [
            Update::Checking,
            Update::Downloading { version: v() },
            Update::Downloaded { version: v() },
            Update::Verified { version: v() },
            replaced(),
        ]
    );
    assert_eq!(std::fs::read(h.home.program()).unwrap(), b"new program");
    assert_eq!(h.app_version(), "0.2.0");
    assert_eq!(
        h.home.bin_files(),
        ["rondun"],
        "nothing left beside the command"
    );
    assert_eq!(
        h.apps_files(),
        ["rondun.app"],
        "nothing left beside the app"
    );
    assert_eq!(s.times_asked("/files/rondun-0.3.0"), 0);
    // Up to date now: the check offers nothing.
    let mut now = h.home.want();
    now.current = "0.2.0".into();
    let app = update::AppWant {
        current: "0.2.0".into(),
        ..h.app()
    };
    assert_eq!(update::check(&feed, &now, Some(&app)).unwrap(), None);
}

#[test]
fn an_app_that_says_another_version_is_refused_and_nothing_changes() {
    let s = StandIn::start();
    let k = key();
    publish_both(
        &s,
        AppRelease {
            key: &k,
            app_key: &k,
            app_says: "0.1.9",
            with_app: true,
        },
    );
    let h = AppHome::new("appver");
    let seen = both_states(&feed(&s, &k), &h);
    assert_eq!(
        seen.last(),
        Some(&Update::Failed(UpdateFailure::Version {
            expected: "0.2.0".into(),
            found: "0.1.9".into()
        }))
    );
    assert_eq!(
        std::fs::read(h.home.program()).unwrap(),
        b"old program",
        "the command stays too"
    );
    assert_eq!(h.app_version(), "0.1.0");
    assert_eq!(h.home.bin_files(), ["rondun"]);
    assert_eq!(h.apps_files(), ["rondun.app"]);
}

#[test]
fn an_app_signed_by_another_key_is_refused_and_nothing_changes() {
    let s = StandIn::start();
    let (ours, theirs) = (key(), key());
    publish_both(
        &s,
        AppRelease {
            key: &ours,
            app_key: &theirs,
            app_says: "0.2.0",
            with_app: true,
        },
    );
    let h = AppHome::new("appsig");
    let seen = both_states(&feed(&s, &ours), &h);
    assert_eq!(seen.last(), Some(&Update::Failed(UpdateFailure::Signature)));
    assert_eq!(std::fs::read(h.home.program()).unwrap(), b"old program");
    assert_eq!(h.app_version(), "0.1.0");
    assert_eq!(h.home.bin_files(), ["rondun"]);
    assert_eq!(h.apps_files(), ["rondun.app"]);
}

#[test]
fn a_version_without_the_app_is_not_offered_to_a_mac() {
    let s = StandIn::start();
    let k = key();
    publish_both(
        &s,
        AppRelease {
            key: &k,
            app_key: &k,
            app_says: "0.2.0",
            with_app: false,
        },
    );
    let h = AppHome::new("noapp");
    let feed = feed(&s, &k);
    assert_eq!(
        update::check(&feed, &h.home.want(), Some(&h.app())).unwrap(),
        None
    );
    // Without the app (Linux, or the command alone), the newest command is offered.
    let offer = update::check(&feed, &h.home.want(), None).unwrap().unwrap();
    assert_eq!(offer.version, "0.3.0");
}

#[test]
fn only_the_program_that_is_older_is_downloaded() {
    let s = StandIn::start();
    let k = key();
    publish_both(
        &s,
        AppRelease {
            key: &k,
            app_key: &k,
            app_says: "0.2.0",
            with_app: true,
        },
    );
    let h = AppHome::new("apponly");
    // The command is 0.2.0 already (a crash between the two last time); the app is not.
    let mut command = h.home.want();
    command.current = "0.2.0".into();
    let end = update::run_both(&feed(&s, &k), &command, Some(&h.app()), |_| {});
    assert_eq!(end, replaced());
    assert_eq!(s.times_asked("/files/rondun-0.2.0"), 0);
    assert_eq!(std::fs::read(h.home.program()).unwrap(), b"old program");
    assert_eq!(h.app_version(), "0.2.0");
}

/// The crash test's child for both programs; as `crash_child`, with the app's folder.
#[test]
fn crash_child_both() {
    let Ok(spec) = std::env::var("UPDATE_TEST_CRASH_BOTH") else {
        return;
    };
    let parts: Vec<&str> = spec.splitn(5, '|').collect();
    let (at, list, key, program, bundle) = (parts[0], parts[1], parts[2], parts[3], parts[4]);
    let feed = Feed {
        list: list.into(),
        key: ReleaseKey::from_hex(key).unwrap(),
    };
    let app = update::AppWant {
        target: TARGET.into(),
        current: "0.1.0".into(),
        bundle: PathBuf::from(bundle),
    };
    update::run_both(&feed, &Home::at(Path::new(program)), Some(&app), |u| {
        let name = match u {
            Update::Checking => "checking",
            Update::Downloaded { .. } => "downloaded",
            Update::Verified { .. } => "verified",
            _ => "",
        };
        if name == at {
            std::process::exit(3);
        }
    });
    std::process::exit(4);
}

/// A crash after each step of a run of both: the app's path holds an app all along, and the
/// next start leaves the old pair or the new pair, never one of each, never neither.
#[test]
fn a_crash_between_steps_of_both_leaves_one_app_and_converges() {
    let s = StandIn::start();
    let k = key();
    publish_both(
        &s,
        AppRelease {
            key: &k,
            app_key: &k,
            app_says: "0.2.0",
            with_app: true,
        },
    );
    let feed = feed(&s, &k);
    for (at, command_after, app_after) in [
        ("checking", &b"old program"[..], "0.1.0"),
        ("downloaded", b"old program", "0.1.0"),
        ("verified", b"new program", "0.2.0"),
    ] {
        let h = AppHome::new(&format!("both-{at}"));
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "crash_child_both",
                "--exact",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(
                "UPDATE_TEST_CRASH_BOTH",
                format!(
                    "{at}|{}|{}|{}|{}",
                    feed.list,
                    feed.key.to_hex(),
                    h.home.program().display(),
                    h.bundle().display()
                ),
            )
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(3), "the child stopped at {at}");
        assert_eq!(
            h.app_version(),
            "0.1.0",
            "{at}: the old app is in place while stopped"
        );
        if at == "verified" {
            assert!(
                h.apps_files().contains(&".rondun.app.new".to_owned()),
                "{at}"
            );
        }
        // The next start: the command's update and the app's are both finished.
        h.next_start();
        assert_eq!(
            std::fs::read(h.home.program()).unwrap(),
            command_after,
            "{at}"
        );
        assert_eq!(h.app_version(), app_after, "{at}");
        assert_eq!(h.home.bin_files(), ["rondun"], "{at}");
        assert_eq!(h.apps_files(), ["rondun.app"], "{at}");
    }
}

/// A list read from a mirror or a test server (`RONDUN_DOWNLOAD_BASE`) names the files under
/// the release's own address; they are downloaded from the list's server, as install.sh does.
/// Before, the updater went to the release's address, and a test server's update failed.
#[test]
fn files_listed_under_the_release_address_come_from_the_lists_server() {
    let s = StandIn::start();
    let k = key();
    let program = b"new program";
    let entry = serde_json::json!({
        "version": "0.2.0", "program": "rondun", "target": TARGET,
        "url": "https://release.invalid/download/0.2.0/rondun-aarch64-apple-darwin",
        "size": program.len(),
        "sha256": hex(&Sha256::digest(program)),
        "signature": hex(k.sign(program).as_ref()),
    });
    let list = serde_json::to_vec(&serde_json::json!({ "versions": [entry] })).unwrap();
    s.put(
        "/download/versions.json.sig",
        hex(k.sign(&list).as_ref()).into_bytes(),
    );
    s.put("/download/versions.json", list);
    s.put(
        "/download/0.2.0/rondun-aarch64-apple-darwin",
        program.to_vec(),
    );
    let home = Home::new("mirror");
    let seen = states(&feed(&s, &k), &home.want());
    assert_eq!(seen.last(), Some(&replaced()), "{seen:?}");
    assert_eq!(std::fs::read(home.program()).unwrap(), b"new program");
}
