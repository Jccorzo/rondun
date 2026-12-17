//! The nudge at a turn's end. Owner: the files-hook area.
//!
//! When a turn ends and the session, since the last turn end looked at, changed Markdown in the
//! repository that reads as a plan or a document for a person (`rules::project_file::plan_like`)
//! and wrote no project file, the agent is told once to save it with `sync_file_write`
//! (`rules::project_file::save_nudge`), naming the files.
//!
//! No tool's stop hook can give the agent text without making it go on (Claude Code and Codex
//! continue the turn on `decision: block`, Grok Build's desktop app sends a follow-up prompt,
//! Antigravity's must never say `continue`), so the turn ends as it would, and the words wait
//! for the session's next event that carries text: its next prompt or tool call. This works the
//! same for every tool.
//!
//! It never stops the hook: any failure leaves the turn as it was, without a nudge.

use platform::Folders;
use rules::Millis;
use rules::project_file::{PLAN_LIKE_READ_MAX, plan_like, save_nudge};
use std::io::Read;
use std::path::Path;

/// The first bytes of a repository file, as text; `None` when it is gone, not a plain file, or
/// its path leaves the repository.
fn head(root: &Path, rel: &str) -> Option<String> {
    if rel.starts_with('/') || rel.split('/').any(|p| p == ".." || p.is_empty()) {
        return None;
    }
    let path = root.join(rel);
    if !std::fs::symlink_metadata(&path).ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(&path)
        .ok()?
        .take(PLAN_LIKE_READ_MAX as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// The plan-like files among `touched`, read under `root`.
pub fn plan_like_files(root: &Path, touched: &[String]) -> Vec<String> {
    touched
        .iter()
        .filter(|p| plan_like(p, head(root, p).as_deref()))
        .cloned()
        .collect()
}

/// At a turn's end: looks at what the session changed since the last look, leaves the nudge
/// for the next event that carries text when one is due, and moves the mark.
pub fn at_turn_end(folders: &Folders, session: &str, root: &Path, now: Millis) -> Option<()> {
    let mut store = store::Store::open(&folders.data().join(store::FILE_NAME)).ok()?;
    let facts = store.save_nudge_facts(session, now).ok()??;
    let files = if facts.saved_project_file {
        Vec::new()
    } else {
        plan_like_files(root, &facts.touched)
    };
    let text = (!files.is_empty()).then(|| save_nudge(&files));
    store
        .settle_save_nudge(session, facts.seen, text.as_deref(), now)
        .ok()?;
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plan_like_files_that_are_there_are_named() {
        let dir = std::env::temp_dir().join(format!("as-nudge-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("docs")).unwrap();
        std::fs::write(dir.join("docs/gtm-plan.md"), "# Go to market\n").unwrap();
        std::fs::write(dir.join("docs/api.md"), "# The API\n").unwrap();
        std::fs::write(dir.join("work.md"), "# Work\n- [ ] one\n- [ ] two\n").unwrap();
        std::fs::write(dir.join("README.md"), "# Plan\n- [ ] one\n- [ ] two\n").unwrap();
        let touched: Vec<String> = [
            "README.md",
            "docs/api.md",
            "docs/gone-plan.md",
            "docs/gtm-plan.md",
            "../outside-plan.md",
            "src/main.rs",
            "work.md",
        ]
        .map(String::from)
        .into();
        assert_eq!(
            plan_like_files(&dir, &touched),
            ["docs/gtm-plan.md", "work.md"]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
