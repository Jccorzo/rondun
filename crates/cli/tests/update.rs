//! An update left half way is finished by the next start of the command, whichever command
//! it is, and `rondun update` says what is in place. The download itself is tested in the
//! `update` crate, against a local stand-in with a key made in the test.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Temp(PathBuf);

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn temp(name: &str) -> Temp {
    let dir = std::env::temp_dir().join(format!("rondun-update-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("home")).unwrap();
    Temp(dir)
}

fn rondun(t: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rondun"))
        .args(args)
        .env("HOME", t.join("home"))
        .env("USERPROFILE", t.join("home"))
        .env("RONDUN_HOME", t.join("as"))
        // No download address, so no test reaches the network.
        .env("RONDUN_DOWNLOAD_BASE", "https://rondun.invalid")
        .output()
        .unwrap()
}

fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| !n.starts_with('.'))
        .collect();
    v.sort();
    v
}

/// The installed command's folder, with a checked new version and its stamp, as a crash
/// between the stamp and the rename leaves it.
fn half_done(t: &Path) -> (PathBuf, PathBuf) {
    let bin = t.join("as").join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let command = bin.join(platform::Os::current().command_name());
    let mut placed = command.file_stem().unwrap().to_owned();
    placed.push(".new");
    if let Some(ext) = command.extension() {
        placed.push(".");
        placed.push(ext);
    }
    std::fs::write(&command, b"old").unwrap();
    std::fs::write(bin.join(placed), b"new").unwrap();
    std::fs::write(bin.join("update-9.9.9.stamp"), b"9.9.9").unwrap();
    (bin, command)
}

#[test]
fn any_command_finishes_an_update_left_half_way() {
    let t = temp("start");
    let (bin, command) = half_done(&t.0);
    let out = rondun(&t.0, &["board"]);
    // Whatever `board` answers here, the update was finished first.
    let _ = out;
    assert_eq!(std::fs::read(&command).unwrap(), b"new");
    assert_eq!(
        names(&bin),
        [command.file_name().unwrap().to_string_lossy()]
    );
}

#[test]
fn update_finishes_and_says_what_is_in_place() {
    let t = temp("update");
    let (bin, command) = half_done(&t.0);
    let out = rondun(&t.0, &["update"]);
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("The command is in place"), "{text}");
    // Without a download address, nothing is downloaded.
    assert!(text.contains("There is no download address yet"), "{text}");
    assert_eq!(std::fs::read(&command).unwrap(), b"new");
    assert_eq!(
        names(&bin),
        [command.file_name().unwrap().to_string_lossy()]
    );
    // Again: nothing to do, and the same answer.
    let again = rondun(&t.0, &["update"]);
    assert!(again.status.success());
    assert_eq!(std::fs::read(&command).unwrap(), b"new");
}

#[test]
fn update_without_an_installed_command_points_at_the_installer() {
    let t = temp("none");
    let out = rondun(&t.0, &["update"]);
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("Run the installer"), "{text}");
}
