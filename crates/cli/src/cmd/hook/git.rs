//! `rondun hook prepare-commit-msg --agent git <file> [source] [commit]`: run by the
//! repository's `prepare-commit-msg` hook (installed by `connect`, open question G1). A commit
//! made below a live agent session's tool gets `Rondun-Session: <id>`
//! (`checkpoint::trailer`); a person's own commit, a merge or a squash is left alone. It never
//! fails a commit: whatever goes wrong, it exits 0 and changes nothing.

use super::super::Exit;
use rules::Millis;
use std::path::Path;

pub fn prepare_commit_msg(args: &[String]) -> Exit {
    let _ = std::panic::catch_unwind(|| {
        let Some(file) = args.first() else { return };
        if matches!(args.get(1).map(String::as_str), Some("merge" | "squash")) {
            return;
        }
        if let Some(session) = session_of_this_commit() {
            let _ = checkpoint::trailer::add(Path::new(file), &session);
        }
    });
    Exit::Done
}

/// The live session whose tool is among this process's ancestors.
fn session_of_this_commit() -> Option<String> {
    let folders = platform::Folders::from_env().ok()?;
    let path = folders.data().join(store::FILE_NAME);
    if !path.exists() {
        return None;
    }
    let mut store = store::Store::open(&path).ok()?;
    // A session's end that the store had no time for says whether it is live.
    let _ = store.drain_spool(&folders.spool(), local_core::daemon::system_now());
    let up: Vec<store::ToolProcess> = platform::ancestors(std::process::id())
        .into_iter()
        .map(|p| store::ToolProcess {
            pid: p.pid,
            started: p.started,
        })
        .collect();
    let now = Millis(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_millis() as i64,
    );
    store.session_of_ancestors(&up, now).ok().flatten()
}
