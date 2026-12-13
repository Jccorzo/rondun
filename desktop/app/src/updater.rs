//! The updater's network part (desktop/experience.md, 6.1 "Signed updates" and 12.1): read the
//! signed list of versions, download the newer program, check it, and put it in place.
//!
//! Two checks, both against the ed25519 key built into the app, never one from the network:
//!
//! 1. The list (`versions.json`) is signed: its signature is the hex text at the same address
//!    plus `.sig`. A list that doesn't check is not read at all.
//! 2. Each file in the list carries its SHA-256 and its own ed25519 signature. The download is
//!    held in memory, checked against both, and only then written to disk.
//!
//! So a mirror, a proxy or a broken download can make an update fail, never install something
//! we didn't sign. The program is replaced with `platform::replace_program`: running copies go
//! on with the old one, and on Windows a running `.exe` is renamed aside first.
//!
//! Each step is a move of `desktop_model::updater::Updater`, the one state of the updater; only
//! a download whose signature and hash checked reaches `Verified`.

use std::path::{Path, PathBuf};
use std::sync::Once;
use std::time::Duration;

use desktop_model::updater::{UpdateFailure, UpdateMove, Updater};
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::Deserialize;
use sha2::{Digest, Sha256};

/// The largest program the updater downloads.
const MAX_SIZE: u64 = 512 * 1024 * 1024;

/// Where updates come from and the key that signs them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Feed {
    /// The list's address, such as `https://<domain>/desktop/versions.json`.
    pub list: String,
    /// The ed25519 public key, 32 bytes.
    pub key: [u8; 32],
}

/// One version of one program for one system, as the list gives it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Entry {
    pub version: String,
    /// The program's name: `agent-sync`, `agent-sync-desktop`.
    pub program: String,
    /// The Rust target it was built for, such as `aarch64-apple-darwin`.
    pub target: String,
    pub url: String,
    pub size: u64,
    /// Hex.
    pub sha256: String,
    /// Hex, 64 bytes: the ed25519 signature of the file.
    pub signature: String,
}

#[derive(Debug, Deserialize)]
struct List {
    versions: Vec<Entry>,
}

/// What to update: which program, built for which system, at which path, and its version now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Want {
    pub program: String,
    pub target: String,
    pub current: String,
    /// The program's file, replaced in place.
    pub path: PathBuf,
}

/// The Rust target this app was built for.
pub fn this_target() -> String {
    let os = match std::env::consts::OS {
        "macos" => "apple-darwin",
        "windows" => "pc-windows-msvc",
        "linux" => "unknown-linux-gnu",
        other => other,
    };
    format!("{}-{os}", std::env::consts::ARCH)
}

/// Runs one whole update: check, download, check again, put in place. `on_move` sees each move
/// as it happens; the last state is returned.
pub fn run(feed: &Feed, want: &Want, on_move: impl Fn(&UpdateMove)) -> Updater {
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let mv = UpdateMove::Fail(UpdateFailure::Download(e.to_string()));
            on_move(&mv);
            return Updater::Idle.step(UpdateMove::Check).step(mv);
        }
    };
    let mut state = Updater::Idle;
    let step = |mv: UpdateMove, state: &mut Updater| {
        on_move(&mv);
        *state = std::mem::take(state).step(mv);
    };
    step(UpdateMove::Check, &mut state);
    let http = match client() {
        Ok(c) => c,
        Err(e) => {
            step(UpdateMove::Fail(UpdateFailure::List(e)), &mut state);
            return state;
        }
    };
    let entry = match rt.block_on(newest(&http, feed, want)) {
        Ok(e) => e,
        Err(f) => {
            step(UpdateMove::Fail(f), &mut state);
            return state;
        }
    };
    step(
        UpdateMove::Listed(entry.as_ref().map(|e| e.version.clone())),
        &mut state,
    );
    let Some(entry) = entry else {
        return state;
    };
    let bytes = match rt.block_on(download(&http, &entry)) {
        Ok(b) => b,
        Err(f) => {
            step(UpdateMove::Fail(f), &mut state);
            return state;
        }
    };
    let checked = file_checks(&feed.key, &entry, &bytes);
    let file = match checked {
        Ok(()) => match write_download(&want.path, &entry, &bytes) {
            Ok(f) => f,
            Err(e) => {
                step(UpdateMove::Fail(UpdateFailure::Download(e)), &mut state);
                return state;
            }
        },
        Err(()) => {
            // Never written: nothing to delete.
            step(
                UpdateMove::Downloaded {
                    file: String::new(),
                    signature_ok: false,
                },
                &mut state,
            );
            return state;
        }
    };
    step(
        UpdateMove::Downloaded {
            file: file.display().to_string(),
            signature_ok: true,
        },
        &mut state,
    );
    let placed = platform::replace_program(&file, &want.path, &entry.version);
    let _ = std::fs::remove_file(&file);
    match placed {
        Ok(()) => step(UpdateMove::HandOver, &mut state),
        Err(e) => step(
            UpdateMove::Fail(UpdateFailure::Install(e.to_string())),
            &mut state,
        ),
    }
    state
}

static PROVIDER: Once = Once::new();

fn client() -> Result<reqwest::Client, String> {
    PROVIDER.call_once(|| {
        // ring, as the core uses; another part of the process may have installed one already.
        #[allow(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        let _ = provider.install_default();
    });
    reqwest::Client::builder()
        .timeout(Duration::from_secs(300))
        .connect_timeout(Duration::from_secs(10))
        .user_agent(concat!("agent-sync-desktop/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| format!("HTTP client: {e}"))
}

/// HTTPS only, except to this machine (tests, a local mirror).
pub fn allowed_url(url: &str) -> Result<reqwest::Url, String> {
    let u = reqwest::Url::parse(url).map_err(|e| format!("{url}: {e}"))?;
    let local = matches!(
        u.host_str(),
        Some("127.0.0.1" | "localhost" | "[::1]" | "::1")
    );
    if u.scheme() == "https" || (u.scheme() == "http" && local) {
        Ok(u)
    } else {
        Err(format!("{url}: updates come only over HTTPS"))
    }
}

async fn get(http: &reqwest::Client, url: &str, max: u64) -> Result<Vec<u8>, String> {
    let u = allowed_url(url)?;
    let mut res = http
        .get(u)
        .send()
        .await
        .map_err(|e| format!("{url}: {e}"))?;
    if !res.status().is_success() {
        return Err(format!("{url}: {}", res.status()));
    }
    let mut out = Vec::new();
    while let Some(chunk) = res.chunk().await.map_err(|e| format!("{url}: {e}"))? {
        out.extend_from_slice(&chunk);
        if out.len() as u64 > max {
            return Err(format!("{url}: larger than the {max} bytes expected"));
        }
    }
    Ok(out)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    let t = text.trim();
    if !t.len().is_multiple_of(2) {
        return None;
    }
    (0..t.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(t.get(i..i + 2)?, 16).ok())
        .collect()
}

fn verify(key: &[u8; 32], message: &[u8], signature_hex: &str) -> bool {
    unhex(signature_hex).is_some_and(|sig| {
        UnparsedPublicKey::new(&ED25519, key)
            .verify(message, &sig)
            .is_ok()
    })
}

/// `1.10.0` is newer than `1.9.2`; `1.0.0` newer than `1.0.0-rc.1`. Text that isn't a version is
/// never newer.
pub fn newer(candidate: &str, current: &str) -> bool {
    fn parse(v: &str) -> Option<(Vec<u64>, Option<&str>)> {
        let v = v.trim().trim_start_matches('v');
        let (core, pre) = match v.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (v, None),
        };
        let nums = core
            .split('.')
            .map(|n| n.parse().ok())
            .collect::<Option<Vec<u64>>>()?;
        Some((nums, pre))
    }
    let (Some((a, ap)), Some((b, bp))) = (parse(candidate), parse(current)) else {
        return false;
    };
    let len = a.len().max(b.len());
    let pad = |v: &Vec<u64>| {
        let mut v = v.clone();
        v.resize(len, 0);
        v
    };
    match pad(&a).cmp(&pad(&b)) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => match (ap, bp) {
            (None, Some(_)) => true,
            (Some(x), Some(y)) => x > y,
            _ => false,
        },
    }
}

/// Reads and checks the list, and picks the newest version for `want` above its current one.
async fn newest(
    http: &reqwest::Client,
    feed: &Feed,
    want: &Want,
) -> Result<Option<Entry>, UpdateFailure> {
    let list = get(http, &feed.list, 4 * 1024 * 1024)
        .await
        .map_err(UpdateFailure::List)?;
    let sig = get(http, &format!("{}.sig", feed.list), 1024)
        .await
        .map_err(UpdateFailure::List)?;
    let sig = String::from_utf8_lossy(&sig);
    if !verify(&feed.key, &list, &sig) {
        return Err(UpdateFailure::List(
            "the list of versions isn't signed with our key".into(),
        ));
    }
    let list: List = serde_json::from_slice(&list)
        .map_err(|e| UpdateFailure::List(format!("the list of versions can't be read: {e}")))?;
    let mut best: Option<Entry> = None;
    for e in list.versions {
        if e.program == want.program
            && e.target == want.target
            && newer(&e.version, &want.current)
            && best.as_ref().is_none_or(|b| newer(&e.version, &b.version))
        {
            best = Some(e);
        }
    }
    Ok(best)
}

async fn download(http: &reqwest::Client, entry: &Entry) -> Result<Vec<u8>, UpdateFailure> {
    if entry.size > MAX_SIZE {
        return Err(UpdateFailure::Download(format!(
            "{} says it is {} bytes, more than an update may be",
            entry.url, entry.size
        )));
    }
    let bytes = get(http, &entry.url, entry.size)
        .await
        .map_err(UpdateFailure::Download)?;
    if bytes.len() as u64 != entry.size {
        return Err(UpdateFailure::Download(format!(
            "{}: {} bytes, not the {} the list says",
            entry.url,
            bytes.len(),
            entry.size
        )));
    }
    Ok(bytes)
}

/// The file's SHA-256 and its ed25519 signature, both from the signed list.
fn file_checks(key: &[u8; 32], entry: &Entry, bytes: &[u8]) -> Result<(), ()> {
    let sum = hex(&Sha256::digest(bytes));
    if !sum.eq_ignore_ascii_case(entry.sha256.trim()) || !verify(key, bytes, &entry.signature) {
        return Err(());
    }
    Ok(())
}

/// Writes the checked bytes beside the program, whole.
fn write_download(program: &Path, entry: &Entry, bytes: &[u8]) -> Result<PathBuf, String> {
    let dir = program
        .parent()
        .ok_or_else(|| format!("{} has no folder", program.display()))?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let file = dir.join(format!(".{}-{}.download", entry.program, entry.version));
    platform::replace_file(&file, bytes).map_err(|e| format!("{}: {e}", file.display()))?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_by_number() {
        assert!(newer("1.10.0", "1.9.2"));
        assert!(newer("0.2.0", "0.1.9"));
        assert!(newer("1.0.0", "1.0.0-rc.1"));
        assert!(newer("1.0.1", "1.0"));
        assert!(!newer("1.0.0", "1.0.0"));
        assert!(!newer("1.0.0-rc.1", "1.0.0"));
        assert!(!newer("nightly", "1.0.0"));
        assert!(!newer("0.9", "1.0.0"));
    }

    #[test]
    fn updates_come_over_https_or_from_this_machine() {
        assert!(allowed_url("https://example.com/v.json").is_ok());
        assert!(allowed_url("http://127.0.0.1:8080/v.json").is_ok());
        assert!(allowed_url("http://localhost/v.json").is_ok());
        assert!(allowed_url("http://example.com/v.json").is_err());
        assert!(allowed_url("file:///etc/passwd").is_err());
    }

    #[test]
    fn hex_reads_back() {
        assert_eq!(unhex(&hex(&[0, 1, 254, 255])), Some(vec![0, 1, 254, 255]));
        assert_eq!(unhex("abc"), None);
        assert_eq!(unhex("zz"), None);
    }

    #[test]
    fn this_target_is_a_rust_target() {
        let t = this_target();
        assert!(t.contains('-') && !t.contains(' '), "{t}");
    }
}
