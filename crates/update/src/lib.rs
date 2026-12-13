//! The one updater, for `agent-sync update` and the desktop app (plan 01, "Start, update,
//! uninstall"; desktop/experience.md, 6.1 "Signed updates" and 12.1).
//!
//! It reads the signed list of versions, downloads the newer program into a part file beside
//! the old one, checks it, and puts it in place. Each run is one [`rules::update::Update`],
//! moved only by `rules::update::update_step`, and every step runs under the program folder's
//! update lock ([`platform::ProgramUpdate`]): a second run that starts meanwhile ends as `Busy`
//! without a request, and whatever a crash leaves is finished by the next start
//! ([`platform::finish_update`]).
//!
//! Two checks, both against the ed25519 key built into the program ([`PUBLIC_KEY`]), never one
//! from the network:
//!
//! 1. The list (`versions.json`) is signed: its signature is the hex text at the same address
//!    plus `.sig`. A list that doesn't check is not read at all.
//! 2. Each file in the list carries its SHA-256 and its own ed25519 signature. The download is
//!    read back from its part file and checked against both before it is placed.
//!
//! So a mirror, a proxy or a broken download can make an update fail, never install something
//! we didn't sign.

use std::io::Write;
use std::path::PathBuf;
use std::sync::Once;
use std::time::Duration;

use ring::signature::{ED25519, UnparsedPublicKey};
use rules::update::{Update, UpdateFailure, UpdateMove, update_step};
use serde::Deserialize;
use sha2::{Digest, Sha256};

/// The public half of the key that signs releases. All zeros until the owner makes one
/// (docs/owner-steps.md, "The updater's signing key"); with it, [`Feed::published`] refuses to
/// update.
pub const PUBLIC_KEY: [u8; 32] = [0; 32];

/// The largest program the updater downloads.
const MAX_SIZE: u64 = 512 * 1024 * 1024;

/// Where updates come from and the key that signs them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Feed {
    /// The list's address, such as `https://<domain>/download/versions.json`.
    pub list: String,
    /// The ed25519 public key, 32 bytes.
    pub key: [u8; 32],
}

impl Feed {
    /// The released list under `download_base` (release.conf's `DOWNLOAD_BASE`), checked with
    /// [`PUBLIC_KEY`]. An error says why there is nothing to update from yet.
    pub fn published(download_base: &str) -> Result<Feed, String> {
        Feed::with_key(download_base, PUBLIC_KEY)
    }

    fn with_key(download_base: &str, key: [u8; 32]) -> Result<Feed, String> {
        let base = download_base.trim().trim_end_matches('/');
        let host = reqwest::Url::parse(base)
            .ok()
            .and_then(|u| u.host_str().map(str::to_owned))
            .unwrap_or_default();
        if host.is_empty() || host.ends_with(".invalid") {
            return Err(format!(
                "There is no download address yet ({base}). Install new versions with the installer."
            ));
        }
        if key == [0; 32] {
            return Err(
                "Updates aren't signed yet. Install new versions with the installer.".into(),
            );
        }
        Ok(Feed {
            list: format!("{base}/download/versions.json"),
            key,
        })
    }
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

/// The Rust target this program was built for.
pub fn this_target() -> String {
    let os = match std::env::consts::OS {
        "macos" => "apple-darwin",
        "windows" => "pc-windows-msvc",
        "linux" => "unknown-linux-gnu",
        other => other,
    };
    format!("{}-{os}", std::env::consts::ARCH)
}

/// Runs one whole update and returns its last state. `on_state` sees each state as it is
/// reached. Blocking: call it outside an async runtime, or use [`run_async`].
pub fn run(feed: &Feed, want: &Want, on_state: impl FnMut(&Update)) -> Update {
    match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt.block_on(run_async(feed, want, on_state)),
        Err(e) => Update::Failed(UpdateFailure::Download(e.to_string())),
    }
}

/// The run and its moves: each move goes through `update_step`, and the caller sees each state.
struct Run<F: FnMut(&Update)> {
    state: Update,
    on_state: F,
}

impl<F: FnMut(&Update)> Run<F> {
    fn step(&mut self, mv: UpdateMove) {
        // A refused move is a bug here; the run stops where it is rather than skip a step.
        let next = update_step(&self.state, mv).unwrap_or_else(|r| {
            Update::Failed(UpdateFailure::Install(format!(
                "the updater went wrong: {r:?}"
            )))
        });
        self.state = next;
        (self.on_state)(&self.state);
    }
}

/// [`run`], for a caller already in an async runtime.
pub async fn run_async(feed: &Feed, want: &Want, on_state: impl FnMut(&Update)) -> Update {
    let mut run = Run {
        state: Update::Idle,
        on_state,
    };
    // Every step under the update lock; taking it finishes what an earlier update left.
    let update = match platform::ProgramUpdate::try_begin(&want.path) {
        Ok(Some(u)) => u,
        Ok(None) => {
            run.step(UpdateMove::Check { lock_taken: false });
            return run.state;
        }
        Err(e) => {
            run.step(UpdateMove::Check { lock_taken: true });
            run.step(UpdateMove::Fail(UpdateFailure::Install(format!(
                "{}: {e}",
                want.path.display()
            ))));
            return run.state;
        }
    };
    run.step(UpdateMove::Check { lock_taken: true });
    let http = match client() {
        Ok(c) => c,
        Err(e) => {
            run.step(UpdateMove::Fail(UpdateFailure::List(e)));
            return run.state;
        }
    };
    let entry = match newest(&http, feed, want).await {
        Ok(e) => e,
        Err(f) => {
            run.step(UpdateMove::Fail(f));
            return run.state;
        }
    };
    run.step(UpdateMove::Listed(
        entry.as_ref().map(|e| e.version.clone()),
    ));
    let Some(entry) = entry else {
        return run.state;
    };

    // Downloading: into a part file, never trusted; a crash leaves it for the next start.
    let part = match update.part() {
        Ok((path, file)) => {
            let written = download(&http, &entry, file).await;
            if let Err(f) = written {
                let _ = update.discard(&path);
                run.step(UpdateMove::Fail(f));
                return run.state;
            }
            path
        }
        Err(e) => {
            run.step(UpdateMove::Fail(UpdateFailure::Install(e.to_string())));
            return run.state;
        }
    };
    run.step(UpdateMove::Downloaded);

    // Checked from the file itself: what is placed is what was checked.
    let (hash_ok, signature_ok) = match std::fs::read(&part) {
        Ok(bytes) => file_checks(&feed.key, &entry, &bytes),
        Err(e) => {
            let _ = update.discard(&part);
            run.step(UpdateMove::Fail(UpdateFailure::Download(e.to_string())));
            return run.state;
        }
    };
    if !(hash_ok && signature_ok) {
        let _ = update.discard(&part);
        run.step(UpdateMove::Checked {
            hash_ok,
            signature_ok,
        });
        return run.state;
    }
    if let Err(e) = update.place(&part, &entry.version) {
        let _ = update.discard(&part);
        run.step(UpdateMove::Fail(UpdateFailure::Install(e.to_string())));
        return run.state;
    }
    run.step(UpdateMove::Checked {
        hash_ok,
        signature_ok,
    });

    // Verified and placed: a crash from here ends with the new version at the next start.
    match update.swap() {
        Ok(()) => run.step(UpdateMove::Swapped),
        Err(e) => run.step(UpdateMove::Fail(UpdateFailure::Install(e.to_string()))),
    }
    run.state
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
        .user_agent(concat!("agent-sync-update/", env!("CARGO_PKG_VERSION")))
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

/// Sends each chunk of `url` to `sink`, refusing more than `max` bytes; returns the count.
async fn get_into(
    http: &reqwest::Client,
    url: &str,
    max: u64,
    mut sink: impl FnMut(&[u8]) -> Result<(), String>,
) -> Result<u64, String> {
    let u = allowed_url(url)?;
    let mut res = http
        .get(u)
        .send()
        .await
        .map_err(|e| format!("{url}: {e}"))?;
    if !res.status().is_success() {
        return Err(format!("{url}: {}", res.status()));
    }
    let mut n = 0u64;
    while let Some(chunk) = res.chunk().await.map_err(|e| format!("{url}: {e}"))? {
        n += chunk.len() as u64;
        if n > max {
            return Err(format!("{url}: larger than the {max} bytes expected"));
        }
        sink(&chunk)?;
    }
    Ok(n)
}

async fn get(http: &reqwest::Client, url: &str, max: u64) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    get_into(http, url, max, |c| {
        out.extend_from_slice(c);
        Ok(())
    })
    .await?;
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

/// Writes the entry's file into `file`, whole: exactly the size the list says, on disk.
async fn download(
    http: &reqwest::Client,
    entry: &Entry,
    mut file: std::fs::File,
) -> Result<(), UpdateFailure> {
    if entry.size > MAX_SIZE {
        return Err(UpdateFailure::Download(format!(
            "{} says it is {} bytes, more than an update may be",
            entry.url, entry.size
        )));
    }
    let n = get_into(http, &entry.url, entry.size, |chunk| {
        file.write_all(chunk).map_err(|e| e.to_string())
    })
    .await
    .map_err(UpdateFailure::Download)?;
    if n != entry.size {
        return Err(UpdateFailure::Download(format!(
            "{}: {n} bytes, not the {} the list says",
            entry.url, entry.size
        )));
    }
    file.sync_all()
        .map_err(|e| UpdateFailure::Download(e.to_string()))
}

/// Whether the file's SHA-256 and its ed25519 signature match the signed list.
fn file_checks(key: &[u8; 32], entry: &Entry, bytes: &[u8]) -> (bool, bool) {
    let sum = hex(&Sha256::digest(bytes));
    (
        sum.eq_ignore_ascii_case(entry.sha256.trim()),
        verify(key, bytes, &entry.signature),
    )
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

    #[test]
    fn nothing_is_published_without_an_address_and_a_key() {
        let placeholder = Feed::published("https://agent-sync.invalid").unwrap_err();
        assert!(placeholder.contains("no download address"), "{placeholder}");
        let unsigned = Feed::published("https://example.com").unwrap_err();
        assert!(unsigned.contains("aren't signed"), "{unsigned}");
        let feed = Feed::with_key("https://example.com/", [7; 32]).unwrap();
        assert_eq!(feed.list, "https://example.com/download/versions.json");
    }
}
