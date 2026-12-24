//! `rondun board`, `claim` and `release`, run as the person runs them, against a store in a
//! temporary folder (`RONDUN_HOME`).

use rules::Millis;
use rules::session::{Agent, HookEvent};
use std::path::PathBuf;
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

fn now() -> Millis {
    Millis(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64,
    )
}

struct Place {
    root: PathBuf,
}

impl Place {
    fn new(name: &str) -> Place {
        let root = std::env::temp_dir().join(format!("as-cli-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("repo").join(".git")).unwrap();
        std::fs::create_dir_all(root.join("elsewhere")).unwrap();
        Place { root }
    }

    fn home(&self) -> PathBuf {
        self.root.join("home")
    }

    fn run(&self, folder: &str, args: &[&str], session: Option<&str>) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_rondun"));
        cmd.args(args)
            .current_dir(self.root.join(folder))
            .env(platform::HOME_VARIABLE, self.home())
            .env_remove("RONDUN_SESSION");
        if let Some(s) = session {
            cmd.env("RONDUN_SESSION", s);
        }
        cmd.output().unwrap()
    }

    fn store(&self) -> store::Store {
        store::Store::open(&self.home().join("data").join(store::FILE_NAME)).unwrap()
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn start(s: &mut store::Store, root_key: &str, conv: &str, seq: i64) -> String {
    started(s, root_key, "repo", conv, seq).handle
}

fn started(
    s: &mut store::Store,
    root_key: &str,
    name: &str,
    conv: &str,
    seq: i64,
) -> store::SessionRow {
    let e = store::Event {
        root_key: root_key.into(),
        repository_name: name.into(),
        agent: api::Word(Agent::ClaudeCode),
        external_id: conv.into(),
        parent_id: None,
        event: api::Word(HookEvent::Start),
        reason: None,
        attended: None,
        at: now().0,
        seq,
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
    };
    s.apply_event(&e, now()).unwrap().session.unwrap()
}

#[test]
fn the_board_says_where_the_person_went_on() {
    let place = Place::new("board-links");
    assert!(place.run("repo", &["board"], None).status.success());
    let mut s = place.store();
    let repo = s.repositories(now()).unwrap().remove(0);
    let mut ids = Vec::new();
    for (conversation, seq) in [("conv-1", 1), ("conv-2", 2)] {
        let handle = start(&mut s, &repo.root_key, conversation, seq);
        ids.push(s.session(&handle, now()).unwrap());
    }
    let api = started(&mut s, "path:/work/api", "api", "conv-3", 3);
    let mut link = |from: &store::SessionRow, to: &store::SessionRow| {
        let said = store::LinkSaid {
            from: &from.id,
            to: &to.id,
            stopped_at: from.worked_at,
            back_at: None,
            state: rules::session_link::LinkState::Linked,
            plan: None,
            first_plan: None,
        };
        s.decide_link(&said, now()).unwrap();
    };
    link(&ids[0], &ids[1]);
    link(&ids[1], &api);
    drop(s);
    let out = place.run("repo", &["board"], None);
    let board = text(&out.stdout);
    let line = |s: &store::SessionRow| {
        let line = board.lines().find(|l| l.contains(&s.handle));
        line.unwrap_or_else(|| panic!("{board}"))
            .trim_end()
            .to_owned()
    };
    let words = "Continued in another Claude Code conversation";
    assert!(line(&ids[0]).ends_with(words), "{board}");
    // The other repository is named.
    assert!(
        line(&ids[1]).ends_with(&format!("{words} (api)")),
        "{board}"
    );
}

#[test]
fn claim_board_and_release_from_the_command_line() {
    let place = Place::new("board");
    let out = place.run("repo", &["board"], None);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(
        text(&out.stdout).contains("No open items"),
        "{}",
        text(&out.stdout)
    );

    let mut s = place.store();
    let repo = s.repositories(now()).unwrap().remove(0);
    s.add_issue(&repo.id, 42, "Login page", now()).unwrap();
    let a = start(&mut s, &repo.root_key, "conv-1", 1);
    let b = start(&mut s, &repo.root_key, "conv-2", 2);
    drop(s);

    // Two sessions run: the command can't guess which.
    let out = place.run("repo", &["claim", "42"], None);
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out.stderr).contains(&a), "{}", text(&out.stderr));

    let out = place.run("repo", &["claim", "42", "--session", &a], None);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(
        text(&out.stdout).contains("took #42"),
        "{}",
        text(&out.stdout)
    );

    // The second is refused with a conflict, and hears who holds it.
    let out = place.run("repo", &["claim", "#42", "--session", &b], None);
    assert_eq!(out.status.code(), Some(3));
    assert!(
        text(&out.stderr).contains("Claude Code"),
        "{}",
        text(&out.stderr)
    );

    let out = place.run("repo", &["board"], None);
    let board = text(&out.stdout);
    assert!(
        board.contains("#42") && board.contains("In progress") && board.contains(&a),
        "{board}"
    );

    let out = place.run("repo", &["board", "--json"], None);
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["items"][0]["status"], "in_progress");

    let out = place.run("repo", &["release"], Some(&a));
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(text(&out.stdout).contains("let go of #42"));
    let out = place.run("repo", &["claim", "42"], Some(&b));
    assert!(out.status.success(), "{}", text(&out.stderr));

    // An unknown item, and a folder outside any repository: wrong use.
    assert_eq!(
        place
            .run("repo", &["claim", "99", "--session", &a], None)
            .status
            .code(),
        Some(2)
    );
    assert_eq!(
        place.run("elsewhere", &["board"], None).status.code(),
        Some(2)
    );
}
