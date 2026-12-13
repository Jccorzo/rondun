//! The updater against a local HTTP stand-in, with a key made in the test: a good update, a list
//! or file that doesn't check, and nothing newer. The program is a file in a temporary folder.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use desktop::updater::{Feed, Want, run};
use desktop_model::updater::{UpdateFailure, UpdateMove, Updater};
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};
use sha2::{Digest, Sha256};

/// Serves fixed files over plain HTTP/1.1 on 127.0.0.1, and counts the requests per path.
struct StandIn {
    base: String,
    files: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
    asked: Arc<Mutex<Vec<String>>>,
}

impl StandIn {
    fn start() -> StandIn {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let files: Arc<Mutex<BTreeMap<String, Vec<u8>>>> = Arc::default();
        let asked: Arc<Mutex<Vec<String>>> = Arc::default();
        let (f, a) = (files.clone(), asked.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                if reader.read_line(&mut line).is_err() {
                    continue;
                }
                let path = line.split(' ').nth(1).unwrap_or("/").to_owned();
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                        break;
                    }
                }
                a.lock().unwrap().push(path.clone());
                let body = f.lock().unwrap().get(&path).cloned();
                let head = match &body {
                    Some(b) => format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        b.len()
                    ),
                    None => {
                        "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_owned()
                    }
                };
                let _ = stream.write_all(head.as_bytes());
                if let Some(b) = body {
                    let _ = stream.write_all(&b);
                }
            }
        });
        StandIn { base, files, asked }
    }

    fn put(&self, path: &str, bytes: Vec<u8>) {
        self.files.lock().unwrap().insert(path.to_owned(), bytes);
    }

    fn asked(&self, path: &str) -> bool {
        self.asked.lock().unwrap().iter().any(|p| p == path)
    }
}

fn key() -> Ed25519KeyPair {
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
    Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// A temporary folder with the program at version 0.1.0.
struct Home(PathBuf);

impl Home {
    fn new(name: &str) -> Home {
        let dir = std::env::temp_dir().join(format!(
            "as-upd-{name}-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::write(dir.join("bin").join("agent-sync"), b"old program").unwrap();
        Home(dir)
    }

    fn program(&self) -> PathBuf {
        self.0.join("bin").join("agent-sync")
    }

    fn want(&self) -> Want {
        Want {
            program: "agent-sync".into(),
            target: "aarch64-apple-darwin".into(),
            current: "0.1.0".into(),
            path: self.program(),
        }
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

/// Publishes `file` as version `version`, signed by `file_key`, in a list signed by `list_key`.
fn publish(
    s: &StandIn,
    list_key: &Ed25519KeyPair,
    file_key: &Ed25519KeyPair,
    version: &str,
    file: &[u8],
    served: &[u8],
) {
    let entry = serde_json::json!({
        "version": version,
        "program": "agent-sync",
        "target": "aarch64-apple-darwin",
        "url": format!("{}/files/agent-sync-{version}", s.base),
        "size": file.len(),
        "sha256": hex(&Sha256::digest(file)),
        "signature": hex(file_key.sign(file).as_ref()),
    });
    // Another system's build and an older one, which must not be picked.
    let other = serde_json::json!({
        "version": "9.0.0", "program": "agent-sync", "target": "x86_64-pc-windows-msvc",
        "url": format!("{}/files/other", s.base), "size": 1, "sha256": "00", "signature": "00",
    });
    let list = serde_json::to_vec(&serde_json::json!({ "versions": [other, entry] })).unwrap();
    s.put(
        "/versions.json.sig",
        hex(list_key.sign(&list).as_ref()).into_bytes(),
    );
    s.put("/versions.json", list);
    s.put(&format!("/files/agent-sync-{version}"), served.to_vec());
}

fn feed(s: &StandIn, k: &Ed25519KeyPair) -> Feed {
    Feed {
        list: format!("{}/versions.json", s.base),
        key: k.public_key().as_ref().try_into().unwrap(),
    }
}

fn moves(feed: &Feed, want: &Want) -> (Updater, Vec<UpdateMove>) {
    let seen = Mutex::new(Vec::new());
    let end = run(feed, want, |m| seen.lock().unwrap().push(m.clone()));
    (end, seen.into_inner().unwrap())
}

#[test]
fn a_signed_newer_version_replaces_the_program() {
    let s = StandIn::start();
    let k = key();
    publish(&s, &k, &k, "0.2.0", b"new program", b"new program");
    let home = Home::new("good");
    let (end, seen) = moves(&feed(&s, &k), &home.want());
    assert_eq!(
        end,
        Updater::HandedOver {
            version: "0.2.0".into()
        },
        "{seen:?}"
    );
    assert!(matches!(
        seen[2],
        UpdateMove::Downloaded {
            signature_ok: true,
            ..
        }
    ));
    assert_eq!(std::fs::read(home.program()).unwrap(), b"new program");
    assert_eq!(home.bin_files(), ["agent-sync"], "nothing left beside it");
    assert!(!s.asked("/files/other"));
}

#[test]
fn a_list_signed_by_another_key_is_not_read() {
    let s = StandIn::start();
    let (ours, theirs) = (key(), key());
    publish(&s, &theirs, &ours, "0.2.0", b"new program", b"new program");
    let home = Home::new("list");
    let (end, _) = moves(&feed(&s, &ours), &home.want());
    assert!(
        matches!(end, Updater::Failed(UpdateFailure::List(_))),
        "{end:?}"
    );
    assert!(!s.asked("/files/agent-sync-0.2.0"), "nothing downloaded");
    assert_eq!(std::fs::read(home.program()).unwrap(), b"old program");
}

#[test]
fn a_changed_download_is_refused_and_leaves_nothing() {
    let s = StandIn::start();
    let k = key();
    // The list is right, the server sends other bytes of the same length.
    publish(&s, &k, &k, "0.2.0", b"new program", b"bad program");
    let home = Home::new("tampered");
    let (end, _) = moves(&feed(&s, &k), &home.want());
    assert_eq!(end, Updater::Failed(UpdateFailure::Signature));
    assert_eq!(std::fs::read(home.program()).unwrap(), b"old program");
    assert_eq!(home.bin_files(), ["agent-sync"]);
}

#[test]
fn a_file_signed_by_another_key_is_refused() {
    let s = StandIn::start();
    let (ours, theirs) = (key(), key());
    // Our list, with the right hash, but the file's signature isn't ours.
    publish(&s, &ours, &theirs, "0.2.0", b"new program", b"new program");
    let home = Home::new("filekey");
    let (end, _) = moves(&feed(&s, &ours), &home.want());
    assert_eq!(end, Updater::Failed(UpdateFailure::Signature));
    assert_eq!(std::fs::read(home.program()).unwrap(), b"old program");
}

#[test]
fn a_longer_download_than_listed_is_refused() {
    let s = StandIn::start();
    let k = key();
    publish(&s, &k, &k, "0.2.0", b"new program", b"new program and more");
    let home = Home::new("long");
    let (end, _) = moves(&feed(&s, &k), &home.want());
    assert!(
        matches!(end, Updater::Failed(UpdateFailure::Download(_))),
        "{end:?}"
    );
    assert_eq!(std::fs::read(home.program()).unwrap(), b"old program");
}

#[test]
fn nothing_newer_downloads_nothing() {
    let s = StandIn::start();
    let k = key();
    publish(&s, &k, &k, "0.1.0", b"same", b"same");
    let home = Home::new("same");
    let (end, seen) = moves(&feed(&s, &k), &home.want());
    assert_eq!(end, Updater::Idle);
    assert_eq!(seen, [UpdateMove::Check, UpdateMove::Listed(None)]);
    assert!(!s.asked("/files/agent-sync-0.1.0"));
}
