//! `cargo xtask versions-list <folder> <version>`: writes `versions.json` and
//! `versions.json.sig` into a release folder, for release.yml to upload last.
//!
//! The list, its address and its signatures are `release::build_list`'s, the same crate the
//! updater reads them with. The download base and the public key are release.conf's. The
//! private key is the 32-byte ed25519 seed in hex, from the environment variable
//! `UPDATE_SIGNING_KEY` (the `release` environment's secret; docs/owner-steps.md), never from a
//! file or an argument. It must be the private half of release.conf's `UPDATE_KEY`, or nothing is
//! written: a list the program can't check would only make every update fail.

use crate::files::write_whole;
use release::{ReleaseKey, ReleasePlaces, ReleaseSigner, VERSIONS_FILE, build_list};
use std::path::Path;

pub fn run(args: &[String]) -> Result<(), Vec<String>> {
    let [folder, version] = args else {
        return Err(vec![
            "usage: UPDATE_SIGNING_KEY=<hex seed> cargo xtask versions-list <folder> <version>"
                .into(),
        ]);
    };
    write(Path::new(folder), version).map_err(|e| vec![e])
}

fn write(folder: &Path, version: &str) -> Result<(), String> {
    let seed = std::env::var("UPDATE_SIGNING_KEY")
        .map_err(|_| "UPDATE_SIGNING_KEY isn't set; nothing was signed".to_owned())?;
    let signer = ReleaseSigner::from_seed_hex(&seed)?;
    drop(seed);
    let published = ReleaseKey::published().map_err(|r| {
        format!("release.conf's UPDATE_KEY can't check updates ({r}); nothing was signed")
    })?;
    if signer.key() != Ok(published) {
        return Err(
            "UPDATE_SIGNING_KEY isn't the private half of release.conf's UPDATE_KEY; nothing was signed"
                .into(),
        );
    }
    let mut files = Vec::new();
    let entries = std::fs::read_dir(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("{}: {e}", folder.display()))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type().is_ok_and(|t| t.is_file()) {
            let bytes = std::fs::read(entry.path()).map_err(|e| format!("{name}: {e}"))?;
            files.push((name, bytes));
        }
    }
    let base = ReleasePlaces::get().download_base;
    let signed = build_list(version, &base, &files, &signer)?;
    // The signature first, then the list, the order release.yml uploads them in.
    let sig = folder.join(format!("{VERSIONS_FILE}.sig"));
    write_whole(&sig, format!("{}\n", signed.signature).as_bytes())
        .map_err(|e| format!("{}: {e}", sig.display()))?;
    let list = folder.join(VERSIONS_FILE);
    write_whole(&list, &signed.list).map_err(|e| format!("{}: {e}", list.display()))?;
    println!(
        "xtask: {} and its .sig name {} files of {version}",
        list.display(),
        release::released_targets().len() * release::PROGRAMS.len()
    );
    Ok(())
}
