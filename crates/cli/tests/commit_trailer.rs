//! The commit trailer end to end (open question G1): the real binary as a tool's hook notes the
//! tool's process (here, this test), then as the repository's `prepare-commit-msg` hook below
//! that process adds `Rondun-Session: <id>`, once, and only while the session is live.
//! Where the system's process ancestry can't be read, no trailer is ever added, and the test
//! checks only that.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_rondun");
const SAMPLE_ROOT: &str = "/Users/someone/work/shop";

struct World {
    dir: PathBuf,
    home: PathBuf,
    repo: PathBuf,
}

impl World {
    fn new(name: &str) -> World {
        let dir =
            std::env::temp_dir().join(format!("rondun-trailer-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let home = dir.join("home");
        let repo = dir.join("shop");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        let ok = Command::new("git")
            .args(["init", "-q"])
            .current_dir(&repo)
            .status()
            .unwrap();
        assert!(ok.success());
        World { dir, home, repo }
    }

    fn rondun(&self, args: &[&str], input: Option<&[u8]>) -> String {
        let mut child = Command::new(BIN)
            .args(args)
            .current_dir(&self.repo)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("RONDUN_HOME", &self.home)
            .env("HOME", &self.dir)
            .env("USERPROFILE", &self.dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        if let Some(bytes) = input {
            stdin.write_all(bytes).unwrap();
        }
        drop(stdin);
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(0), "{args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// A Claude Code hook event for conversation `conv`, run by this process as the tool.
    fn tool_event(&self, name: &str, conv: &str) {
        let s = testkit::hooks::sample(name);
        let old = s.expect["session"].as_str().unwrap_or_default().to_owned();
        // Inside JSON text the path is written escaped: a Windows path has backslashes.
        let repo = serde_json::to_string(&self.repo.to_string_lossy()).unwrap();
        let input = String::from_utf8(s.input.clone())
            .unwrap()
            .replace(SAMPLE_ROOT, &repo[1..repo.len() - 1])
            .replace(&old, conv);
        self.rondun(
            &["hook", &s.event_arg, "--agent", &s.agent_flag],
            Some(input.as_bytes()),
        );
    }

    fn commit_message(&self, text: &str) -> PathBuf {
        let file = self.dir.join("COMMIT_EDITMSG");
        std::fs::write(&file, text).unwrap();
        file
    }

    fn prepare(&self, file: &Path, source: &[&str]) -> String {
        let mut args = vec!["hook", "prepare-commit-msg", "--agent", "git"];
        let file = file.to_string_lossy().into_owned();
        args.push(&file);
        args.extend_from_slice(source);
        self.rondun(&args, None);
        std::fs::read_to_string(&file).unwrap()
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn a_commit_below_a_live_session_names_it_once() {
    let w = World::new("live");
    // No session yet: a person's commit stays as it is.
    let file = w.commit_message("Fix the login page\n");
    assert_eq!(w.prepare(&file, &[]), "Fix the login page\n");

    w.tool_event("claude-code/session-start", "conv-1");
    if platform::process_info(std::process::id()).is_none() {
        assert_eq!(w.prepare(&file, &["message"]), "Fix the login page\n");
        return;
    }
    let text = w.prepare(&file, &["message"]);
    let session = rules::github::session_trailer(&text)
        .expect("a trailer")
        .to_owned();
    assert_eq!(text.matches("Rondun-Session").count(), 1, "{text}");
    // Again (an amend): still once.
    let again = w.prepare(&file, &["commit", "HEAD"]);
    assert_eq!(again.matches("Rondun-Session").count(), 1, "{again}");
    assert_eq!(
        rules::github::session_trailer(&again),
        Some(session.as_str())
    );
    // A merge's message is left alone.
    let merge = w.commit_message("Merge branch 'x'\n");
    assert_eq!(w.prepare(&merge, &["merge"]), "Merge branch 'x'\n");

    // Once the session ends, its tool's commits are a person's again. An end hook has little time
    // and gives up without a word, so on a slow machine the end may need another try.
    let mut text = String::new();
    for _ in 0..10 {
        w.tool_event("claude-code/session-end", "conv-1");
        let later = w.commit_message("Tidy up\n");
        text = w.prepare(&later, &["message"]);
        if text == "Tidy up\n" {
            break;
        }
    }
    assert_eq!(text, "Tidy up\n");
}

/// The store is busy for longer than a session's end may take (another program is writing): the
/// end is kept, and the next one to look at the store reads it first.
#[test]
fn an_end_the_store_had_no_time_for_still_ends_the_session() {
    if platform::process_info(std::process::id()).is_none() {
        return;
    }
    let w = World::new("busy");
    w.tool_event("claude-code/session-start", "conv-1");
    let file = w.commit_message("Fix the login page\n");
    assert!(w.prepare(&file, &["message"]).contains("Rondun-Session"));

    let db = w.home.join("data").join(store::FILE_NAME);
    let db = rusqlite::Connection::open(db).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    w.tool_event("claude-code/session-end", "conv-1");
    db.execute_batch("COMMIT").unwrap();
    drop(db);
    let later = w.commit_message("Tidy up\n");
    assert_eq!(w.prepare(&later, &["message"]), "Tidy up\n");
}

/// The store is busy for as long as a session's start waits for it: the start is kept with the
/// tool's process, so a commit made right after it names the session all the same.
#[test]
fn a_commit_names_a_session_whose_start_the_store_had_no_time_for() {
    if platform::process_info(std::process::id()).is_none() {
        return;
    }
    let w = World::new("busy-start");
    w.tool_event("claude-code/session-start", "conv-0");
    w.tool_event("claude-code/session-end", "conv-0");
    let db = w.home.join("data").join(store::FILE_NAME);
    let db = rusqlite::Connection::open(db).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    w.tool_event("claude-code/session-start", "conv-1");
    db.execute_batch("COMMIT").unwrap();
    drop(db);
    let file = w.commit_message("Fix the login page\n");
    let text = w.prepare(&file, &["message"]);
    assert!(text.contains("Rondun-Session"), "{text}");
}

/// The end comes while the repository can't be read (here a git config that doesn't open, as on a
/// network disk that is away): the end is kept all the same, and ends the conversation's session
/// once someone looks at the store.
#[test]
fn an_end_whose_repository_was_not_found_in_time_still_ends_the_session() {
    if platform::process_info(std::process::id()).is_none()
        || platform::Os::current() == platform::Os::Windows
    {
        return;
    }
    let w = World::new("slow-repository");
    w.tool_event("claude-code/session-start", "conv-1");
    let file = w.commit_message("Fix the login page\n");
    assert!(w.prepare(&file, &["message"]).contains("Rondun-Session"));

    let config = w.repo.join(".git/config");
    let kept = std::fs::read(&config).unwrap();
    std::fs::remove_file(&config).unwrap();
    let made = Command::new("mkfifo").arg(&config).status().unwrap();
    assert!(made.success());
    let started = std::time::Instant::now();
    w.tool_event("claude-code/session-end", "conv-1");
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
    std::fs::remove_file(&config).unwrap();
    std::fs::write(&config, kept).unwrap();

    let later = w.commit_message("Tidy up\n");
    assert_eq!(w.prepare(&later, &["message"]), "Tidy up\n");
}

/// A newer rondun changed the store and this hook is still the old one: the end waits in the
/// spool.
#[test]
fn an_end_a_newer_store_does_not_take_is_kept() {
    if platform::process_info(std::process::id()).is_none() {
        return;
    }
    let w = World::new("newer-store");
    w.tool_event("claude-code/session-start", "conv-1");
    let db = w.home.join("data").join(store::FILE_NAME);
    let set = |change: i64| {
        let db = rusqlite::Connection::open(&db).unwrap();
        let now: i64 = db
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        db.pragma_update(None, "user_version", now + change)
            .unwrap();
    };
    set(1);
    w.tool_event("claude-code/session-end", "conv-1");
    set(-1);
    let later = w.commit_message("Tidy up\n");
    assert_eq!(w.prepare(&later, &["message"]), "Tidy up\n");
}
