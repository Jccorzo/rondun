//! Many hook processes race on one `local.db`, and some are killed in the middle (plan 01, "Two
//! tools writing at once"): never two holders of one item, no half-written claim, and the
//! database stays intact.
//!
//! Each child is this test binary run again as `race_child`: it records a start event through
//! `store::spool::record` (spooling when the lock isn't free in 500 ms), takes one of a few
//! items, sometimes lets go, and records its end. The parent keeps `AT_ONCE` children running,
//! kills some of them at a random moment, and checks the history afterwards.
//!
//! `RONDUN_RACE=<n>` sets how many processes; the default is 2,000.

use rules::Millis;
use rules::claim::ClaimState;
use rules::session::{Agent, HookEvent};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use store::{Event, Store};

const ITEMS: i64 = 5;
const AT_ONCE: usize = 16;

fn now() -> Millis {
    Millis(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64,
    )
}

fn seq() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos() as i64
}

fn event(n: u64, kind: HookEvent) -> Event {
    Event {
        root_key: "path:/race".into(),
        repository_name: "race".into(),
        agent: api::Word(Agent::ClaudeCode),
        external_id: format!("conv-{n}"),
        parent_id: None,
        event: api::Word(kind),
        reason: None,
        attended: None,
        at: now().0,
        seq: seq(),
        paths: vec![],
        tool_digests: vec![],
        title: None,
        repeat_key: None,
        ran_shell: false,
        carries_context: true,
        takes_waiting: true,
        transcript_path: None,
        prompt: None,
        folder: None,
        limit_resets_at: None,
        tool: None,
    }
}

/// A small random number from the process id and the clock; good enough to spread the work.
fn pick(n: u64, modulo: u64) -> u64 {
    let x =
        (seq() as u64) ^ (n.wrapping_mul(0x9E37_79B9_7F4A_7C15)) ^ u64::from(std::process::id());
    let x = x ^ (x >> 33);
    x.wrapping_mul(0xff51_afd7_ed55_8ccd) % modulo
}

#[test]
#[ignore = "run by the race test as a child process"]
fn race_child() {
    let Some(dir) = std::env::var_os("RONDUN_RACE_DIR") else {
        return;
    };
    let dir = PathBuf::from(dir);
    let n: u64 = std::env::var("RONDUN_RACE_N").unwrap().parse().unwrap();
    let store::spool::Recorded::Applied(answer) =
        store::spool::record(&dir, &event(n, HookEvent::Start), now()).unwrap()
    else {
        return; // Spooled: this session has no row yet, so it takes nothing.
    };
    let session = answer.session.unwrap().id;
    let mut s = match Store::open(&dir.join(store::FILE_NAME)) {
        Ok(s) => s,
        Err(_) => return,
    };
    let repo = s.repository_by_key("path:/race", now()).unwrap().unwrap();
    let number = 1 + pick(n, ITEMS as u64) as i64;
    let Ok(item) = s.item_by_ref(&repo.id, &number.to_string(), now()) else {
        return;
    };
    if s.claim(
        &item.id,
        &session,
        None,
        rules::actions::Surface::Agent,
        now(),
    )
    .is_ok()
        && pick(n + 1, 2) == 0
    {
        let _ = s.release(&session, rules::actions::Surface::Agent, now());
    }
    let _ = store::spool::record(&dir, &event(n, HookEvent::End), now());
}

fn spawn(dir: &Path, n: u64) -> Child {
    Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "race_child", "--ignored", "--quiet"])
        .env("RONDUN_RACE_DIR", dir)
        .env("RONDUN_RACE_N", n.to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

#[test]
fn processes_race_and_some_are_killed_never_two_holders() {
    let total: u64 = std::env::var("RONDUN_RACE")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2_000);
    let dir = std::env::temp_dir().join(format!("as-race-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    {
        let mut s = Store::open(&dir.join(store::FILE_NAME)).unwrap();
        let repo = s
            .ensure_repository(
                &store::RepositorySpec {
                    root_key: "path:/race".into(),
                    name: "race".into(),
                },
                now(),
            )
            .unwrap();
        for i in 1..=ITEMS {
            s.add_issue(&repo.id, i, &format!("Item {i}"), now())
                .unwrap();
        }
    }

    let start = Instant::now();
    let mut running: Vec<(Child, Option<Instant>)> = Vec::new();
    let (mut next, mut killed) = (0u64, 0u64);
    while next < total || !running.is_empty() {
        while running.len() < AT_ONCE && next < total {
            // About one in seven is killed, at a moment between 0 and 20 ms after it starts.
            let kill_at = (pick(next, 7) == 0)
                .then(|| Instant::now() + Duration::from_millis(pick(next + 7, 20)));
            running.push((spawn(&dir, next), kill_at));
            next += 1;
        }
        let mut i = 0;
        while i < running.len() {
            let (child, kill_at) = &mut running[i];
            if let Some(at) = kill_at
                && Instant::now() >= *at
            {
                if child.try_wait().unwrap().is_none() {
                    child.kill().unwrap();
                    killed += 1;
                }
                *kill_at = None;
            }
            if child.try_wait().unwrap().is_some() {
                running.swap_remove(i);
            } else {
                i += 1;
            }
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let took = start.elapsed();

    let mut s = Store::open(&dir.join(store::FILE_NAME)).unwrap();
    let spooled = s.drain_spool(&dir.join("spool"), now()).unwrap();
    let check = rusqlite::Connection::open(dir.join(store::FILE_NAME)).unwrap();
    let ok: String = check
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ok, "ok");

    // Never two holders. Claims are read in the order they were written (rowid): every claim of
    // an item but its last has ended. Times can't show the order: each process reads its clock
    // before it waits for the lock.
    let mut stmt = check
        .prepare("SELECT item_id, state, ended_at FROM claims ORDER BY item_id, rowid")
        .unwrap();
    let rows: Vec<(String, String, Option<i64>)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let mut claims = 0;
    for pair in rows.windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        if a.0 == b.0 {
            assert!(
                a.1 != "held" && a.2.is_some(),
                "two holders of {}: {a:?} then {b:?}",
                a.0
            );
        }
    }
    for (_, state, ended_at) in &rows {
        claims += 1;
        let state: ClaimState = state.parse().unwrap();
        assert_eq!(state == ClaimState::Held, ended_at.is_none());
    }
    let held: i64 = check
        .query_row(
            "SELECT count(*) FROM claims WHERE state = 'held' GROUP BY item_id ORDER BY 1 DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    assert!(held <= 1);
    eprintln!(
        "{total} processes, {killed} killed, {claims} claims, {} spooled events read back, {:?}",
        spooled.done, took
    );
    assert!(claims > 0, "no process ever took an item");
    // Windows deletes no file that is open: close both connections first.
    drop(stmt);
    drop(check);
    drop(s);
    std::fs::remove_dir_all(&dir).unwrap();
}
