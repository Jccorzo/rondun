//! The one updater, for `rondun update` and the desktop app (plan 01, "Start, update,
//! uninstall"; desktop/experience.md, 6.1 "Signed updates" and 12.1).
//!
//! It reads the signed list of versions, downloads the newer program into a part file beside
//! the old one, checks it, and puts it in place. On a Mac the app asks for the desktop app too
//! ([`AppWant`]): both come from the same version, both are checked before either is placed,
//! and the app's folder is swapped in whole ([`platform::AppBundle`]). Each run is one [`rules::update::Update`],
//! moved only by `rules::update::update_step`, and every step runs under the program folder's
//! update lock ([`platform::ProgramUpdate`]): a second run that starts meanwhile ends as `Busy`
//! without a request, and whatever a crash leaves is finished by the next start
//! ([`platform::finish_update`]).
//!
//! Two checks, both against the ed25519 key built into the program (release.conf's
//! `UPDATE_KEY`, read by [`release::ReleaseKey`]), never one from the network, and both strict
//! (`verify_strict`: a weak key, a small-order `R` and a non-canonical `s` are refused):
//!
//! 1. The list (`versions.json`) is signed: its signature is the hex text at the same address
//!    plus `.sig`. A list that doesn't check is not read at all.
//! 2. Each file in the list carries its SHA-256 and its own ed25519 signature. The download is
//!    read back from its part file and checked against both before it is placed.
//!
//! So a mirror, a proxy or a broken download can make an update fail, never install something
//! we didn't sign. While the key is the placeholder there is no [`Feed`], so nothing is checked
//! or installed.

use std::io::Write;
use std::path::PathBuf;
use std::sync::Once;
use std::time::Duration;

pub use release::{Entry, ReleaseKey, this_target};
use release::{ReleasePlaces, VersionList};
use rules::update::{Update, UpdateFailure, UpdateMove, update_step};
use sha2::{Digest, Sha256};

/// The largest program the updater downloads.
const MAX_SIZE: u64 = 512 * 1024 * 1024;

/// How long to wait before reading the list and its signature once more when they don't match:
/// release.yml writes the signature, then the list, so a reader in between sees a new
/// signature beside the old list.
const LIST_RETRY: Duration = Duration::from_secs(1);

/// The variable that names another download base than release.conf's.
pub const DOWNLOAD_BASE_VARIABLE: &str = "RONDUN_DOWNLOAD_BASE";

/// Where updates come from and the key that signs them. There is no feed without a usable key:
/// [`ReleaseKey`] can't hold the placeholder or a weak key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Feed {
    /// The list's address, such as `https://<domain>/download/versions.json`.
    pub list: String,
    pub key: ReleaseKey,
}

impl Feed {
    /// The released list under release.conf's `DOWNLOAD_BASE`, checked with its `UPDATE_KEY`.
    /// `RONDUN_DOWNLOAD_BASE` names another base (a mirror, or a test server), as it does for
    /// install.sh; the list must still be signed with `UPDATE_KEY`. An error says, in plain
    /// words, why there is nothing to update from yet.
    pub fn published() -> Result<Feed, String> {
        let list = match std::env::var(DOWNLOAD_BASE_VARIABLE) {
            Ok(base) if !base.trim().is_empty() => release::versions_url(&base)?,
            _ => ReleasePlaces::get().versions_url()?,
        };
        let key = ReleaseKey::published().map_err(|r| r.says().to_owned())?;
        Ok(Feed { list, key })
    }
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

/// The desktop app to update with the command, on a Mac: the app folder at `bundle`
/// (`~/Applications/rondun.app`), listed as [`release::MAC_APP`] for `target`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppWant {
    pub target: String,
    /// The running app's version.
    pub current: String,
    pub bundle: PathBuf,
}

/// What the signed list offers: one version, and its entry for each program older than it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    pub version: String,
    pub command: Option<Entry>,
    pub app: Option<Entry>,
}

/// The newest version that has a build of every program asked for (both come from the same
/// version) and is newer than at least one of them.
fn pick(versions: Vec<Entry>, command: &Want, app: Option<&AppWant>) -> Option<Offer> {
    let has = |program: &str, target: &str, version: &str| {
        versions
            .iter()
            .find(|e| e.program == program && e.target == target && e.version == version)
            .cloned()
    };
    let mut best: Option<Offer> = None;
    for e in versions
        .iter()
        .filter(|e| e.program == command.program && e.target == command.target)
    {
        let v = &e.version;
        let app_entry = match app {
            Some(a) => match has(release::MAC_APP, &a.target, v) {
                Some(found) => Some(found),
                None => continue,
            },
            None => None,
        };
        let command_older = newer(v, &command.current);
        let app_older = app.is_some_and(|a| newer(v, &a.current));
        if !(command_older || app_older) || best.as_ref().is_some_and(|b| !newer(v, &b.version)) {
            continue;
        }
        best = Some(Offer {
            version: v.clone(),
            command: command_older.then(|| e.clone()),
            app: if app_older { app_entry } else { None },
        });
    }
    best
}

/// Reads the signed list and says which version it offers, without downloading or locking
/// anything: `None` when every program is up to date. Blocking.
pub fn check(
    feed: &Feed,
    command: &Want,
    app: Option<&AppWant>,
) -> Result<Option<Offer>, UpdateFailure> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| UpdateFailure::List(e.to_string()))?;
    rt.block_on(async {
        let http = client().map_err(UpdateFailure::List)?;
        offer(&http, feed, command, app).await
    })
}

/// Runs one whole update of the command and returns its last state. `on_state` sees each state
/// as it is reached. Blocking: call it outside an async runtime, or use [`run_async`].
pub fn run(feed: &Feed, want: &Want, on_state: impl FnMut(&Update)) -> Update {
    run_both(feed, want, None, on_state)
}

/// Runs one whole update of the command and, when `app` is given, the desktop app, from the
/// same version. Blocking.
pub fn run_both(
    feed: &Feed,
    command: &Want,
    app: Option<&AppWant>,
    on_state: impl FnMut(&Update),
) -> Update {
    match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt.block_on(run_both_async(feed, command, app, on_state)),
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

    fn fail(&mut self, f: UpdateFailure) -> Update {
        self.step(UpdateMove::Fail(f));
        self.state.clone()
    }
}

/// [`run`], for a caller already in an async runtime.
pub async fn run_async(feed: &Feed, want: &Want, on_state: impl FnMut(&Update)) -> Update {
    run_both_async(feed, want, None, on_state).await
}

/// [`run_both`], for a caller already in an async runtime.
///
/// Every step runs under the command folder's update lock, for both programs. Nothing is put
/// in place until every download has passed every check: a bad file of either leaves both
/// programs as they were. Then the command and the app are placed with their stamps
/// (`Verified`), and swapped in (`Replaced`); a crash after placing is finished by the next
/// start ([`platform::finish_update`], [`platform::AppBundle::finish`]).
pub async fn run_both_async(
    feed: &Feed,
    want: &Want,
    app: Option<&AppWant>,
    on_state: impl FnMut(&Update),
) -> Update {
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
            return run.fail(UpdateFailure::Install(format!(
                "{}: {e}",
                want.path.display()
            )));
        }
    };
    run.step(UpdateMove::Check { lock_taken: true });
    let bundle = app.map(|a| platform::AppBundle::at(&a.bundle));
    if let Some(b) = &bundle
        && let Err(e) = b.finish(&update)
    {
        return run.fail(UpdateFailure::Install(format!(
            "{}: {e}",
            b.path().display()
        )));
    }
    let http = match client() {
        Ok(c) => c,
        Err(e) => return run.fail(UpdateFailure::List(e)),
    };
    let offer = match offer(&http, feed, want, app).await {
        Ok(o) => o,
        Err(f) => return run.fail(f),
    };
    run.step(UpdateMove::Listed(
        offer.as_ref().map(|o| o.version.clone()),
    ));
    let Some(offer) = offer else {
        return run.state;
    };
    let version = offer.version.clone();

    // Downloading: each file into a part file beside the command, never trusted; a crash
    // leaves them for the next start.
    let mut parts: Vec<PathBuf> = Vec::new();
    let discard = |parts: &[PathBuf]| {
        for p in parts {
            let _ = update.discard(p);
        }
    };
    let mut fetched: Vec<(Entry, PathBuf)> = Vec::new();
    for entry in [&offer.command, &offer.app].into_iter().flatten() {
        match update.part() {
            Ok((path, file)) => {
                parts.push(path.clone());
                if let Err(f) =
                    download(&http, &file_url(&feed.list, &entry.url), entry, file).await
                {
                    discard(&parts);
                    return run.fail(f);
                }
                fetched.push((entry.clone(), path));
            }
            Err(e) => {
                discard(&parts);
                return run.fail(UpdateFailure::Install(e.to_string()));
            }
        }
    }
    run.step(UpdateMove::Downloaded);

    // Checked from the files themselves: what is placed is what was checked.
    let (mut hash_ok, mut signature_ok) = (true, true);
    for (entry, path) in &fetched {
        match std::fs::read(path) {
            Ok(bytes) => {
                let (h, s) = file_checks(&feed.key, entry, &bytes);
                hash_ok &= h;
                signature_ok &= s;
            }
            Err(e) => {
                discard(&parts);
                return run.fail(UpdateFailure::Download(e.to_string()));
            }
        }
    }
    if !(hash_ok && signature_ok) {
        discard(&parts);
        run.step(UpdateMove::Checked {
            hash_ok,
            signature_ok,
            version: Ok(()),
        });
        return run.state;
    }
    // The app's archive, signed and whole, unpacked beside the app; then its version.
    let mut unpacked: Option<PathBuf> = None;
    if let (Some(b), Some(entry)) = (&bundle, &offer.app) {
        let archive = fetched
            .iter()
            .find(|(e, _)| e == entry)
            .map(|(_, p)| p.clone());
        let opened = archive.map(|a| {
            let r = b.unpack(&update, &a);
            let _ = update.discard(&a);
            r
        });
        match opened {
            Some(Ok(app)) => {
                let found = platform::bundle_version(&app).unwrap_or_else(|_| "no version".into());
                if found != version {
                    let _ = b.discard(&app);
                    discard(&parts);
                    run.step(UpdateMove::Checked {
                        hash_ok,
                        signature_ok,
                        version: Err(found),
                    });
                    return run.state;
                }
                unpacked = Some(app);
            }
            Some(Err(e)) => {
                discard(&parts);
                return run.fail(UpdateFailure::Install(e.to_string()));
            }
            None => {
                discard(&parts);
                return run.fail(UpdateFailure::Install(
                    "the app's download is missing".into(),
                ));
            }
        }
    }
    // Placed with their stamps: from here a crash ends with the new version in place.
    let placed = (|| -> std::io::Result<()> {
        if let Some((_, part)) = fetched
            .iter()
            .find(|(e, _)| Some(e) == offer.command.as_ref())
        {
            update.place(part, &version)?;
        }
        if let (Some(b), Some(app)) = (&bundle, &unpacked) {
            b.place(&update, app, &version)?;
        }
        Ok(())
    })();
    if let Err(e) = placed {
        if let (Some(b), Some(app)) = (&bundle, &unpacked) {
            let _ = b.discard(app);
        }
        discard(&parts);
        return run.fail(UpdateFailure::Install(e.to_string()));
    }
    run.step(UpdateMove::Checked {
        hash_ok,
        signature_ok,
        version: Ok(()),
    });

    let swapped = update.swap().and_then(|()| match &bundle {
        Some(b) if unpacked.is_some() => b.swap(&update).map(|_| ()),
        _ => Ok(()),
    });
    match swapped {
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
        .user_agent(concat!("rondun-update/", env!("CARGO_PKG_VERSION")))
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

/// Reads and checks the list, and picks what it offers for `want` (and `app`).
async fn offer(
    http: &reqwest::Client,
    feed: &Feed,
    want: &Want,
    app: Option<&AppWant>,
) -> Result<Option<Offer>, UpdateFailure> {
    let list = match signed_list(http, feed).await? {
        Some(list) => list,
        None => {
            // Perhaps a release was being written between the two reads: read both once more.
            tokio::time::sleep(LIST_RETRY).await;
            signed_list(http, feed).await?.ok_or_else(|| {
                UpdateFailure::List("the list of versions isn't signed with our key".into())
            })?
        }
    };
    let list: VersionList = serde_json::from_slice(&list)
        .map_err(|e| UpdateFailure::List(format!("the list of versions can't be read: {e}")))?;
    Ok(pick(list.versions, want, app))
}

/// The list's bytes when its signature checks, `None` when it doesn't. The list is read before
/// its signature, the reverse of the order release.yml writes them in.
async fn signed_list(
    http: &reqwest::Client,
    feed: &Feed,
) -> Result<Option<Vec<u8>>, UpdateFailure> {
    let list = get(http, &feed.list, 4 * 1024 * 1024)
        .await
        .map_err(UpdateFailure::List)?;
    let sig = get(http, &format!("{}.sig", feed.list), 1024)
        .await
        .map_err(UpdateFailure::List)?;
    let sig = String::from_utf8_lossy(&sig);
    Ok(feed.key.verify(&list, &sig).then_some(list))
}

/// Where to download an entry's file: from the server the list came from. An entry's
/// `<base>/download/...` address is read under the list's base, so a mirror or a test server
/// (`RONDUN_DOWNLOAD_BASE`) serves the files too, as it does for install.sh. Safe: what is
/// placed is checked against the signed SHA-256 and signature, wherever its bytes came from.
fn file_url(list: &str, url: &str) -> String {
    const MARK: &str = "/download/";
    match (list.rfind(MARK), url.find(MARK)) {
        (Some(l), Some(u)) => format!("{}{}", &list[..l], &url[u..]),
        _ => url.to_owned(),
    }
}

/// Writes the entry's file into `file`, whole: exactly the size the list says, on disk.
async fn download(
    http: &reqwest::Client,
    url: &str,
    entry: &Entry,
    mut file: std::fs::File,
) -> Result<(), UpdateFailure> {
    if entry.size > MAX_SIZE {
        return Err(UpdateFailure::Download(format!(
            "{} says it is {} bytes, more than an update may be",
            url, entry.size
        )));
    }
    let n = get_into(http, &url, entry.size, |chunk| {
        file.write_all(chunk).map_err(|e| e.to_string())
    })
    .await
    .map_err(UpdateFailure::Download)?;
    if n != entry.size {
        return Err(UpdateFailure::Download(format!(
            "{}: {n} bytes, not the {} the list says",
            url, entry.size
        )));
    }
    file.sync_all()
        .map_err(|e| UpdateFailure::Download(e.to_string()))
}

/// Whether the file's SHA-256 and its ed25519 signature match the signed list.
fn file_checks(key: &ReleaseKey, entry: &Entry, bytes: &[u8]) -> (bool, bool) {
    let sum = release::hex(&Sha256::digest(bytes));
    (
        sum.eq_ignore_ascii_case(entry.sha256.trim()),
        key.verify(bytes, &entry.signature),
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
    fn files_come_from_the_lists_server() {
        let list = "http://127.0.0.1:8080/download/versions.json";
        assert_eq!(
            file_url(
                list,
                "https://rondun.com/download/0.1.3/rondun-aarch64-apple-darwin"
            ),
            "http://127.0.0.1:8080/download/0.1.3/rondun-aarch64-apple-darwin"
        );
        assert_eq!(
            file_url(
                "https://mirror.example/rondun/download/versions.json",
                "https://rondun.com/download/0.1.3/x"
            ),
            "https://mirror.example/rondun/download/0.1.3/x"
        );
        let same = "https://rondun.com/download/0.1.3/x";
        assert_eq!(
            file_url("https://rondun.com/download/versions.json", same),
            same
        );
        // An address outside a download folder is read as it is.
        assert_eq!(
            file_url(list, "https://other.example/f"),
            "https://other.example/f"
        );
    }

    #[test]
    fn this_target_is_a_rust_target() {
        let t = this_target();
        assert!(t.contains('-') && !t.contains(' '), "{t}");
    }

    #[test]
    fn nothing_is_checked_or_installed_while_the_key_is_the_placeholder() {
        // release.conf's feed: its list under the download base, or, while it has no domain or
        // no key, why not, in plain words.
        match Feed::published() {
            Ok(feed) => assert_eq!(Ok(feed.list), release::ReleasePlaces::get().versions_url()),
            Err(why) => assert!(
                why.contains("no download address") || why.contains("aren't signed"),
                "{why}"
            ),
        }
        // And with an address, the placeholder key still gives no feed.
        assert_eq!(
            ReleaseKey::from_bytes(&[0; 32]).unwrap_err().says(),
            "Updates aren't signed yet. Install new versions with the installer."
        );
    }
}
