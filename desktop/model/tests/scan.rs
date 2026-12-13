//! The desktop's crate rules and brand scan (desktop/experience.md, 12.1 and 12.2). It reads files
//! and `cargo metadata` at run time, so hushrun runs it as its own check (`desktop-scan`) without
//! test reuse: any file of its scope reruns it.

use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("workspace root")
}

/// No desktop crate reaches the core's crates or the server: the app talks to the core only
/// through the socket.
#[test]
fn desktop_crates_never_depend_on_the_core() {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let out = Command::new(cargo)
        .args([
            "metadata",
            "--format-version",
            "1",
            "--no-deps",
            "--offline",
        ])
        .current_dir(root())
        .output()
        .expect("cargo metadata");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let meta: serde_json::Value = serde_json::from_slice(&out.stdout).expect("metadata JSON");
    let forbidden = [
        "store",
        "local-core",
        "server",
        "server-db",
        "adapters",
        "settings-writer",
        "checkpoint",
        "cli",
    ];
    for package in meta["packages"].as_array().expect("packages") {
        let name = package["name"].as_str().unwrap_or_default();
        if !name.starts_with("desktop") {
            continue;
        }
        for dep in package["dependencies"].as_array().expect("dependencies") {
            let dep = dep["name"].as_str().unwrap_or_default();
            assert!(!forbidden.contains(&dep), "{name} depends on {dep}");
            if name == "desktop-views" {
                assert_ne!(
                    dep, "desktop-link",
                    "desktop-views must not reach the socket"
                );
            }
        }
    }
}

/// Colours live only in `desktop/views/src/brand.rs` (and the theme files).
#[test]
fn no_colour_outside_brand_rs() {
    let mut stack = vec![root().join("desktop")];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).expect("read desktop folder") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "rs")
                && !path.ends_with("brand.rs")
                && !path.ends_with("scan.rs")
            {
                let text = std::fs::read_to_string(&path).expect("read");
                assert!(
                    !text.contains("rgb(0x"),
                    "{} has a colour: use brand.rs",
                    path.display()
                );
            }
        }
    }
}
