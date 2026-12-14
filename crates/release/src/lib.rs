//! What a release is, in one place for every reader: where it is downloaded from, the key that
//! signs it, and the signed list of versions the updater reads (plan 01, decision 1, and "Start,
//! update, uninstall").
//!
//! - [`ReleasePlaces`] reads `release.conf`: the download base and the GitHub repository. The
//!   command, `connect --cloud`, the updater and the desktop app all read it from here;
//!   release.yml reads the same file.
//! - [`ReleaseKey`] is the ed25519 key updates are checked with. It can't hold the placeholder
//!   or a weak (small-order) key, and it checks with `verify_strict`, which also refuses
//!   non-canonical signatures and a small-order `R`. A plain ed25519 verify accepts, for a
//!   small-order key, signatures anyone can make.
//! - [`VersionList`] is `<base>/download/versions.json`; [`build_list`] writes it from a release's
//!   files and signs it, for release.yml (`cargo xtask versions-list`).
//!
//! No network and no disk here: the `update` crate downloads and installs.

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The one file that names the download places and the update key.
pub const RELEASE_CONF: &str = include_str!("release.conf");

fn conf_value(key: &str) -> String {
    RELEASE_CONF
        .lines()
        .find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
        .unwrap_or_default()
        .trim()
        .to_owned()
}

/// The product's team server, `https://…`: where a sign-in goes when no address was given or
/// saved. `None` when [`RELEASE_CONF`] names none.
pub fn team_server() -> Option<String> {
    Some(conf_value("TEAM_SERVER"))
        .filter(|s| s.starts_with("https://") && s.len() > "https://".len())
}

/// Where releases come from: [`RELEASE_CONF`], read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleasePlaces {
    /// `https://<domain>`; a `.invalid` placeholder until there is a domain.
    pub download_base: String,
    /// `owner/name` on GitHub, the second copy.
    pub github_repository: String,
}

impl ReleasePlaces {
    pub fn get() -> ReleasePlaces {
        ReleasePlaces {
            download_base: conf_value("DOWNLOAD_BASE"),
            github_repository: conf_value("GITHUB_REPOSITORY"),
        }
    }

    /// Whether the download base is still the placeholder, which never answers.
    pub fn base_is_placeholder(&self) -> bool {
        self.download_base.ends_with(".invalid") || self.download_base.contains(".invalid/")
    }

    /// Where a version's `SHA256SUMS` is, the product's domain first.
    pub fn sums_urls(&self, version: &str) -> Vec<String> {
        let mut out = Vec::new();
        if !self.base_is_placeholder() && !self.download_base.is_empty() {
            let base = self.download_base.trim_end_matches('/');
            out.push(format!("{base}/download/{version}/SHA256SUMS"));
        }
        if !self.github_repository.is_empty() {
            out.push(format!(
                "https://github.com/{}/releases/download/v{version}/SHA256SUMS",
                self.github_repository
            ));
        }
        out
    }

    /// The address of the signed list of versions, or why there is none yet.
    pub fn versions_url(&self) -> Result<String, String> {
        versions_url(&self.download_base)
    }
}

/// `<base>/download/versions.json`, or why `base` can't serve one (empty, not a URL, or the
/// `.invalid` placeholder).
pub fn versions_url(download_base: &str) -> Result<String, String> {
    let base = download_base.trim().trim_end_matches('/');
    let host = base
        .split_once("://")
        .map(|(_, rest)| rest.split(['/', '?', '#']).next().unwrap_or_default())
        .unwrap_or_default();
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
    let name = host.split(':').next().unwrap_or_default();
    if name.is_empty() || name.ends_with(".invalid") {
        return Err(format!(
            "There is no download address yet ({base}). Install new versions with the installer."
        ));
    }
    Ok(format!("{base}/download/{VERSIONS_FILE}"))
}

/// The list's file name under `<base>/download/`; its signature is this name plus `.sig`.
pub const VERSIONS_FILE: &str = "versions.json";

/// Why a key isn't used to check updates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyRefused {
    /// release.conf's `UPDATE_KEY` is empty or all zeros: the owner hasn't made a key yet.
    Placeholder,
    /// Not 32 bytes of hex, or not a point on the curve.
    NotAKey,
    /// A small-order point: anyone can make signatures that a plain verify accepts.
    Weak,
}

impl KeyRefused {
    pub fn says(self) -> &'static str {
        match self {
            KeyRefused::Placeholder => {
                "Updates aren't signed yet. Install new versions with the installer."
            }
            KeyRefused::NotAKey => {
                "The update key in this build isn't an ed25519 public key, so nothing is updated. Install new versions with the installer."
            }
            KeyRefused::Weak => {
                "The update key in this build is a weak key anyone could sign for, so nothing is updated. Install new versions with the installer."
            }
        }
    }
}

impl std::fmt::Display for KeyRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.says())
    }
}

/// An ed25519 public key that updates are checked with. It is never the placeholder or a weak
/// key: [`ReleaseKey::from_bytes`] refuses both.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReleaseKey(VerifyingKey);

impl ReleaseKey {
    /// The key release.conf names (`UPDATE_KEY`).
    pub fn published() -> Result<ReleaseKey, KeyRefused> {
        ReleaseKey::from_hex(&conf_value("UPDATE_KEY"))
    }

    pub fn from_hex(text: &str) -> Result<ReleaseKey, KeyRefused> {
        let text = text.trim();
        if text.is_empty() {
            return Err(KeyRefused::Placeholder);
        }
        let bytes: [u8; 32] = unhex(text)
            .and_then(|b| b.try_into().ok())
            .ok_or(KeyRefused::NotAKey)?;
        ReleaseKey::from_bytes(&bytes)
    }

    pub fn from_bytes(bytes: &[u8; 32]) -> Result<ReleaseKey, KeyRefused> {
        if *bytes == [0; 32] {
            return Err(KeyRefused::Placeholder);
        }
        let key = VerifyingKey::from_bytes(bytes).map_err(|_| KeyRefused::NotAKey)?;
        if key.is_weak() {
            return Err(KeyRefused::Weak);
        }
        Ok(ReleaseKey(key))
    }

    pub fn to_bytes(&self) -> [u8; 32] {
        self.0.to_bytes()
    }

    pub fn to_hex(&self) -> String {
        hex(&self.to_bytes())
    }

    /// Whether `signature_hex` (64 bytes in hex) is this key's signature of `message`, checked
    /// strictly: a non-canonical `s` or a small-order `R` is refused.
    pub fn verify(&self, message: &[u8], signature_hex: &str) -> bool {
        let Some(bytes) = unhex(signature_hex).and_then(|b| <[u8; 64]>::try_from(b).ok()) else {
            return false;
        };
        let signature = Signature::from_bytes(&bytes);
        self.0.verify_strict(message, &signature).is_ok()
    }
}

/// The private key that signs a release, from its 32-byte seed in hex (the CI secret). Only
/// release.yml and tests make one.
pub struct ReleaseSigner(SigningKey);

impl ReleaseSigner {
    pub fn from_seed_hex(text: &str) -> Result<ReleaseSigner, String> {
        let seed: [u8; 32] = unhex(text)
            .and_then(|b| b.try_into().ok())
            .ok_or("the signing key isn't 64 hex digits (the 32-byte ed25519 seed)")?;
        Ok(ReleaseSigner(SigningKey::from_bytes(&seed)))
    }

    /// Its public half, as the updater would check with it.
    pub fn key(&self) -> Result<ReleaseKey, KeyRefused> {
        ReleaseKey::from_bytes(&self.0.verifying_key().to_bytes())
    }

    /// The signature of `message`, in hex.
    pub fn sign_hex(&self, message: &[u8]) -> String {
        hex(&self.0.sign(message).to_bytes())
    }
}

/// One version of one program for one system, as the list gives it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub version: String,
    /// The program's name: `rondun`, or [`MAC_APP`] for the desktop app's archive.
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

/// `<base>/download/versions.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionList {
    pub versions: Vec<Entry>,
}

/// The programs a release publishes for the updater, each as one file per target.
pub const PROGRAMS: &[&str] = &["rondun"];

/// The desktop app for macOS, as the list names it: `rondun.app` in a `.tar.gz`
/// ([`mac_app_file_name`]). A release lists it for a macOS target when the folder has it;
/// install.sh puts it in `~/Applications`, and the app's updater replaces it there
/// (`update::AppWant`), from the same version as the command.
pub const MAC_APP: &str = "rondun.app";

/// The systems releases are built for (dist-workspace.toml's `targets`), as `(OS, ARCH)` of
/// `std::env::consts`.
const SYSTEMS: &[(&str, &str)] = &[
    ("macos", "aarch64"),
    ("macos", "x86_64"),
    ("linux", "aarch64"),
    ("linux", "x86_64"),
    ("windows", "aarch64"),
    ("windows", "x86_64"),
];

/// The Rust target a release builds for a system. Linux builds are `musl`, as install.sh
/// picks them.
fn target_for(os: &str, arch: &str) -> String {
    let os = match os {
        "macos" => "apple-darwin",
        "windows" => "pc-windows-msvc",
        "linux" => "unknown-linux-musl",
        other => other,
    };
    format!("{arch}-{os}")
}

/// The release target this program updates from: the list's `target` for this system.
pub fn this_target() -> String {
    target_for(std::env::consts::OS, std::env::consts::ARCH)
}

/// Every target a release has a program for.
pub fn released_targets() -> Vec<String> {
    SYSTEMS
        .iter()
        .map(|(os, arch)| target_for(os, arch))
        .collect()
}

/// The name of a program's file in a release's folder: `rondun-<target>`, with `.exe` on
/// Windows.
pub fn program_file_name(program: &str, target: &str) -> String {
    if target.contains("-windows-") {
        format!("{program}-{target}.exe")
    } else {
        format!("{program}-{target}")
    }
}

/// The name of the desktop app's archive for a macOS target: `rondun.app-<target>.tar.gz`, which
/// holds the folder `rondun.app`.
pub fn mac_app_file_name(target: &str) -> String {
    format!("{MAC_APP}-{target}.tar.gz")
}

/// The signed list of one release: the bytes of `versions.json` and the hex text of
/// `versions.json.sig`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedList {
    pub list: Vec<u8>,
    pub signature: String,
}

/// Builds and signs `versions.json` for `version` from a release folder's files (name and
/// bytes). `targets` are the systems this release has builds for: some or all of
/// [`released_targets`], never another. Every program of [`PROGRAMS`] must be there for each,
/// named by [`program_file_name`]; the macOS app ([`mac_app_file_name`]) is listed when it is
/// there; other files (archives, scripts) are left out. Each entry's URL is
/// `<base>/download/<version>/<name>`, and each file is signed itself, so the updater checks the
/// file and the list.
pub fn build_list(
    version: &str,
    download_base: &str,
    targets: &[String],
    files: &[(String, Vec<u8>)],
    signer: &ReleaseSigner,
) -> Result<SignedList, String> {
    if version.is_empty()
        || !version
            .split('.')
            .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(format!("{version:?} isn't a version such as 1.2.3"));
    }
    let list_url = versions_url(download_base)?;
    let base = list_url.trim_end_matches(VERSIONS_FILE);
    signer.key().map_err(|r| r.says().to_owned())?;
    let known = released_targets();
    if targets.is_empty() {
        return Err("the release names no target; nothing was signed".into());
    }
    if let Some(odd) = targets.iter().find(|t| !known.contains(t)) {
        return Err(format!(
            "{odd} isn't a target releases are built for ({}); nothing was signed",
            known.join(", ")
        ));
    }
    let entry = |program: &str, target: &str, name: &str, bytes: &[u8]| Entry {
        version: version.to_owned(),
        program: program.to_owned(),
        target: target.to_owned(),
        url: format!("{base}{version}/{name}"),
        size: bytes.len() as u64,
        sha256: hex(&Sha256::digest(bytes)),
        signature: signer.sign_hex(bytes),
    };
    let find = |name: &str| files.iter().find(|(n, _)| n == name).map(|(_, b)| b);
    let mut versions = Vec::new();
    let mut missing = Vec::new();
    for program in PROGRAMS {
        for target in known.iter().filter(|t| targets.contains(t)) {
            let name = program_file_name(program, target);
            match find(&name) {
                Some(bytes) => versions.push(entry(program, target, &name, bytes)),
                None => missing.push(name),
            }
        }
    }
    for target in known
        .iter()
        .filter(|t| targets.contains(t) && t.ends_with("-apple-darwin"))
    {
        let name = mac_app_file_name(target);
        if let Some(bytes) = find(&name) {
            versions.push(entry(MAC_APP, target, &name, bytes));
        }
    }
    if !missing.is_empty() {
        return Err(format!(
            "the release has no file for {}; nothing was signed",
            missing.join(", ")
        ));
    }
    let mut list = serde_json::to_vec_pretty(&VersionList { versions })
        .map_err(|e| format!("versions.json: {e}"))?;
    list.push(b'\n');
    let signature = signer.sign_hex(&list);
    Ok(SignedList { list, signature })
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn unhex(text: &str) -> Option<Vec<u8>> {
    let t = text.trim();
    if !t.len().is_multiple_of(2) {
        return None;
    }
    (0..t.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(t.get(i..i + 2)?, 16).ok())
        .collect()
}

#[cfg(test)]
mod tests;
