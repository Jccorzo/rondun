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
use update::{Feed, Want, run};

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

fn unhex(t: &str) -> Vec<u8> {
    (0..t.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&t[i..i + 2], 16).unwrap())
        .collect()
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
        std::fs::write(dir.join("bin").join("agent-sync"), b"old program").unwrap();
        Home(dir)
    }

    fn at(program: &Path) -> Want {
        Want {
            program: "agent-sync".into(),
            target: TARGET.into(),
            current: "0.1.0".into(),
            path: program.to_owned(),
        }
    }

    fn program(&self) -> PathBuf {
        self.0.join("bin").join("agent-sync")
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
        "program": "agent-sync",
        "target": TARGET,
        "url": format!("{}/files/agent-sync-0.2.0", s.base),
        "size": r.listed.len(),
        "sha256": hex(&Sha256::digest(r.listed)),
        "signature": hex(r.file_key.sign(r.signed).as_ref()),
    });
    // Another system's build, which must not be picked.
    let other = serde_json::json!({
        "version": "9.0.0", "program": "agent-sync", "target": "x86_64-pc-windows-msvc",
        "url": format!("{}/files/other", s.base), "size": 1, "sha256": "00", "signature": "00",
    });
    let list = serde_json::to_vec(&serde_json::json!({ "versions": [other, entry] })).unwrap();
    s.put(
        "/download/versions.json.sig",
        hex(r.list_key.sign(&list).as_ref()).into_bytes(),
    );
    s.put("/download/versions.json", list);
    s.put("/files/agent-sync-0.2.0", r.served.to_vec());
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
        key: k.public_key().as_ref().try_into().unwrap(),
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
    assert_eq!(home.bin_files(), ["agent-sync"], "nothing left beside it");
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
    assert_eq!(home.bin_files(), ["agent-sync"]);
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
    assert_eq!(home.bin_files(), ["agent-sync"]);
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
        s.times_asked("/files/agent-sync-0.2.0"),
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
    assert_eq!(home.bin_files(), ["agent-sync"]);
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
    assert_eq!(s.times_asked("/files/agent-sync-0.2.0"), 0);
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
    assert_eq!(s.times_asked("/files/agent-sync-0.2.0"), 1);
    assert_eq!(std::fs::read(home.program()).unwrap(), b"new program");
    assert_eq!(home.bin_files(), ["agent-sync"]);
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
        key: unhex(key).try_into().unwrap(),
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
                hex(&feed.key),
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
            "checking" => assert_eq!(left, ["agent-sync"], "{at}"),
            "downloaded" => assert!(
                left.iter().any(|f| f.starts_with("agent-sync.part-")),
                "{at}: {left:?}"
            ),
            _ => assert!(
                left.contains(&"agent-sync.new".to_owned())
                    && left.contains(&"update-0.2.0.stamp".to_owned()),
                "{at}: {left:?}"
            ),
        }
        // The next start: a hook, the app, or the command.
        platform::finish_update(&home.program()).unwrap();
        assert_eq!(std::fs::read(home.program()).unwrap(), after_start, "{at}");
        assert_eq!(home.bin_files(), ["agent-sync"], "{at}");
        // And a run after it ends with the new version.
        let seen = states(&feed, &home.want());
        assert_eq!(seen.last(), Some(&replaced()), "{at}");
        assert_eq!(std::fs::read(home.program()).unwrap(), b"new program");
        assert_eq!(home.bin_files(), ["agent-sync"], "{at}");
    }
}
