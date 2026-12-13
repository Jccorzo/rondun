//! The trailer that names the agent session a commit was made in (open question G1,
//! `rules::github::session_trailer_line`). The merge gate reads it to refuse a pull request
//! whose head commit comes from a session that was taken over or revoked. It is added by the
//! repository's `prepare-commit-msg` hook only for a commit made inside a live agent session.

use std::path::Path;
use std::process::Command;

/// Adds `Agent-Sync-Session: <session>` to the commit message in `file`, with
/// `git interpret-trailers`, so git's own trailer rules (comments, other trailers) hold. A
/// message that already names this session is left alone; one naming another session (an
/// amend by a new session) gets this one instead. Returns whether the file changed.
pub fn add(file: &Path, session: &str) -> std::io::Result<bool> {
    let before = std::fs::read_to_string(file)?;
    if rules::github::session_trailer(&before) == Some(session) {
        return Ok(false);
    }
    let out = Command::new("git")
        .args([
            "interpret-trailers",
            "--in-place",
            "--if-exists",
            "replace",
            "--trailer",
        ])
        .arg(rules::github::session_trailer_line(session))
        .arg(file)
        .output()?;
    if !out.status.success() {
        return Err(std::io::Error::other(
            String::from_utf8_lossy(&out.stderr).trim().to_owned(),
        ));
    }
    Ok(std::fs::read_to_string(file)? != before)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    #[test]
    fn the_trailer_is_added_once_and_follows_a_new_session() {
        let t = TempDir::new("trailer");
        let file = t.path().join("COMMIT_EDITMSG");
        std::fs::write(
            &file,
            "Fix the login page\n\nSigned-off-by: A <a@example.com>\n",
        )
        .unwrap();
        assert!(add(&file, "s-1").unwrap());
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(rules::github::session_trailer(&text), Some("s-1"));
        assert!(text.contains("Signed-off-by: A <a@example.com>"), "{text}");
        // Never twice.
        assert!(!add(&file, "s-1").unwrap());
        assert_eq!(text.matches("Agent-Sync-Session").count(), 1);
        // An amend by another session names that one, still once.
        assert!(add(&file, "s-2").unwrap());
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(rules::github::session_trailer(&text), Some("s-2"));
        assert_eq!(text.matches("Agent-Sync-Session").count(), 1, "{text}");
    }
}
