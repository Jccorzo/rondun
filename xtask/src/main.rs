//! `cargo xtask`: the generators and checks of this repository.
//!
//! - `cargo xtask gen` writes `contract/schema.json` and `contract/examples/*.json` from `api`.
//! - `cargo xtask gen --check` fails when a generated file is missing, stale or extra.
//! - `cargo xtask scopes` writes the `scopes:` block of `hushrun.yaml` from `cargo metadata`.
//! - `cargo xtask scopes --check` fails when that block is stale, and on the other rules of
//!   06, section 3.4 (see `scopes.rs`).
//! - `cargo xtask versions-list <folder> <version> [--targets <t1,t2>]` writes a release's signed
//!   `versions.json` (see `versions.rs`); release.yml and scripts/release-local.sh run it.
//! - `cargo xtask update-key` prints the public half of the signing key in
//!   `UPDATE_SIGNING_KEY`, the value release.conf's `UPDATE_KEY` takes.

mod files;
mod generate;
mod scopes;
mod versions;

use std::path::PathBuf;
use std::process::ExitCode;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let check = args.iter().any(|a| a == "--check");
    let result = match args.first().map(String::as_str) {
        Some("gen") => generate::run(&root(), check),
        Some("scopes") => scopes::run(&root(), check),
        Some("versions-list") => versions::run(&args[1..]),
        Some("update-key") => versions::public_key(),
        _ => {
            eprintln!(
                "usage: cargo xtask gen [--check] | cargo xtask scopes [--check] | cargo xtask versions-list <folder> <version> [--targets <t1,t2>] | cargo xtask update-key"
            );
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(problems) => {
            for p in &problems {
                eprintln!("xtask: {p}");
            }
            ExitCode::FAILURE
        }
    }
}
