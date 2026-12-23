//! Asking another provider to review a session's work (`local_review_start`). It saves a
//! checkpoint of the session the way a handover does, writes the same summary with a review
//! brief into `.rondun/review/`, and writes a start script there. It starts no takeover, moves
//! no claim and makes no launch row: the session goes on as it was, and the reviewer shows as a
//! session of its own.
use super::*;
use api::local::{LocalReviewStart, LocalReviewStarted};

pub(crate) fn start_review(
    local: &StoreLocal,
    folders: &Folders,
    req: &LocalReviewStart,
    now: Millis,
) -> Result<LocalReviewStarted, Refusal> {
    review_with(local, folders, req, now, find_executable)
}

/// [`start_review`], with the way the reviewer's program is found passed in.
fn review_with(
    local: &StoreLocal,
    folders: &Folders,
    req: &LocalReviewStart,
    now: Millis,
    find: impl Fn(Agent) -> Option<PathBuf>,
) -> Result<LocalReviewStarted, Refusal> {
    let reviewer = req.with.0;
    let row = local
        .with(|s, t| s.session(req.session.as_str(), t))
        .map_err(store_refusal)?;
    if !row.state.is_open() {
        return Err(Refusal::with_message(
            Code::WrongState,
            "This session has ended, so there is no work of it to review here.",
        ));
    }
    if rules::attention::reviewers(Some(row.agent), [reviewer]).is_empty() {
        return Err(Refusal::with_message(
            Code::BadInput,
            format!(
                "Ask another provider than {} to review this session.",
                row.agent.label()
            ),
        ));
    }
    let exe = find(reviewer).ok_or_else(|| {
        Refusal::with_message(
            Code::NotAllowed,
            format!("{} was not found on this computer.", reviewer.label()),
        )
    })?;
    let shelf = Shelf::new(folders.checkpoints());
    let saved = fallback_checkpoint(local, &shelf, &row, now)?;
    let f = &saved.facts;
    let raw = PathBuf::from(&f.folder);
    let folder = platform::canonical_path(&raw).unwrap_or(raw);
    let scratch = shelf.root().join(format!(".review-{}", store::new_id()));
    let drift = restore::drift(&folder, &scratch, &saved.bundle())
        .map_err(|e| Refusal::with_message(Code::Unavailable, e.to_string()))?;
    let conversation = match (&f.transcript, Agent::parse(&f.agent)) {
        (Some(path), Some(agent)) => transcript::read(agent, Path::new(path)),
        _ => Err(f
            .conversation_note
            .clone()
            .unwrap_or_else(|| "no conversation file was recorded".into())),
    };
    let (live_plan_path, live_plan) =
        prepare::live_plan(local, folders, Some(&row.repository_id), &row.id, &folder);
    let plan = saved.plan().or(live_plan);
    let mut h = handover::build(
        &handover::Context {
            facts: f,
            conversation,
            drift: Some(drift),
            folder: &folder,
            plan: plan.as_deref(),
            live_plan_path: live_plan_path.as_deref(),
        },
        &Redactor::for_checkout(&folder),
    );
    let item = local
        .try_with(|s, t| held_item(s, &row.id, t))
        .ok()
        .flatten();
    let title = row
        .title
        .clone()
        .or_else(|| item.and_then(|i| i.title))
        .unwrap_or_else(|| row.handle.clone());
    let date = rules::project_file::utc_minute(now);
    let file = rules::project_file::review_path(&date[..10], &title);
    h.prompt = handover::review_prompt(
        &title,
        row.agent.label(),
        live_plan_path.as_deref(),
        h.plan.is_some(),
        &file,
        launch::read_only(reviewer),
    );
    let failed = |e: std::io::Error| Refusal::with_message(Code::Unavailable, e.to_string());
    handover::write_review(&folder, &h).map_err(failed)?;
    let l = launch::review(reviewer, &folder, &h.prompt, exe.parent()).map_err(failed)?;
    Ok(LocalReviewStarted {
        command: launch::run_script(&l.script),
        script: l.script.to_string_lossy().into_owned(),
        folder: folder.to_string_lossy().into_owned(),
        file,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rules::session::HookEvent;

    fn git(dir: &Path, args: &[&str]) {
        let out = Process::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn a_review_saves_a_checkpoint_writes_its_own_folder_and_leaves_the_handover_and_claim_alone() {
        let root = std::env::temp_dir().join(format!("rc-review-{}", &store::new_id()[..8]));
        let _ = fs::remove_dir_all(&root);
        let repo = root.join("repo");
        fs::create_dir_all(root.join("home")).unwrap();
        fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        fs::write(repo.join("login.txt"), "old\n").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "init"]);
        let repo = platform::canonical_path(&repo).unwrap();
        fs::write(repo.join("login.txt"), "new\n").unwrap();
        // A handover written earlier stays as it is.
        fs::create_dir_all(repo.join(handover::DIR)).unwrap();
        fs::write(repo.join(handover::DIR).join("start.sh"), "earlier").unwrap();

        let folders = Folders::resolve(
            Os::current(),
            &platform::Vars {
                home: Some(root.join("home")),
                rondun_home: Some(root.join("rn")),
                user_id: Some("test".into()),
                ..Default::default()
            },
        )
        .unwrap();
        folders.create().unwrap();
        let now = Millis(1_700_000_000_000);
        let mut db = Store::open(&folders.data().join(store::FILE_NAME)).unwrap();
        let ev = store::Event {
            root_key: format!("path:{}", repo.display()),
            repository_name: "demo".into(),
            agent: api::Word(Agent::ClaudeCode),
            external_id: "claude-1".into(),
            parent_id: None,
            event: api::Word(HookEvent::AfterTools),
            reason: None,
            attended: Some(true),
            at: now.0,
            seq: 1,
            paths: vec!["login.txt".into()],
            tool_digests: Vec::new(),
            title: Some("Fix the login page".into()),
            repeat_key: None,
            ran_shell: false,
            carries_context: true,
            takes_waiting: true,
            transcript_path: None,
            prompt: None,
            folder: Some(repo.to_string_lossy().into_owned()),
            limit_resets_at: None,
            tool: None,
        };
        let session = db.apply_event(&ev, now).unwrap().session.unwrap().id;
        let turn = store::Event {
            event: api::Word(HookEvent::TurnDone),
            paths: vec![],
            seq: 2,
            at: now.0 + 1,
            ..ev
        };
        db.apply_event(&turn, now).unwrap();
        let claim_before = db.held_claim(&session, now).unwrap();
        assert!(claim_before.is_some(), "the session holds its work");
        let local = StoreLocal::new(db, || Millis(1_700_000_000_000));
        local.keep_files_in(folders.clone());
        let shelf = Shelf::new(folders.checkpoints());
        assert!(shelf.newest(&session, now).is_none());

        let fake = root.join("home/bin/codex");
        let req = |with: Agent| LocalReviewStart {
            session: api::SessionId::new(session.clone()),
            with: with.into(),
        };
        // Its own provider is not asked, and a provider that is not here is said plainly.
        let own = review_with(&local, &folders, &req(Agent::ClaudeCode), now, |_| None);
        assert_eq!(own.unwrap_err().code, Code::BadInput);
        let missing = review_with(&local, &folders, &req(Agent::Codex), now, |_| None).unwrap_err();
        assert_eq!(missing.code, Code::NotAllowed);
        assert_eq!(missing.message, "Codex was not found on this computer.");
        assert!(shelf.newest(&session, now).is_none(), "nothing saved yet");

        let started = review_with(&local, &folders, &req(Agent::Codex), now, |_| {
            Some(fake.clone())
        })
        .unwrap();
        let dir = repo.join(handover::REVIEW_DIR);
        assert_eq!(started.folder, repo.to_string_lossy());
        assert_eq!(
            PathBuf::from(&started.script),
            dir.join("start.sh"),
            "{started:?}"
        );
        assert_eq!(started.command, launch::run_script(&dir.join("start.sh")));
        assert_eq!(started.file, "reviews/2023-11-14-fix-the-login-page.md");
        let brief = fs::read_to_string(dir.join("prompt.txt")).unwrap();
        assert!(brief.starts_with("Review: Fix the login page\n"), "{brief}");
        assert!(brief.contains("the work Claude Code did in this folder"));
        assert!(brief.contains(&started.file));
        assert!(dir.join("summary.md").is_file());
        let script = fs::read_to_string(dir.join("start.sh")).unwrap();
        assert!(script.contains("--sandbox read-only"), "{script}");
        assert!(!script.contains(handover::TAKEOVER_VAR));

        assert_eq!(
            fs::read_to_string(repo.join(handover::DIR).join("start.sh")).unwrap(),
            "earlier"
        );
        assert!(
            shelf.newest(&session, now).is_some(),
            "a checkpoint is saved"
        );
        let (claim_after, launch, open) = local
            .try_with(|s, t| {
                (
                    s.held_claim(&session, t).unwrap(),
                    s.active_launch_for_session(&session, t).unwrap(),
                    s.session(&session, t).unwrap().state.is_open(),
                )
            })
            .unwrap();
        assert_eq!(
            claim_after.map(|c| (c.id, c.state)),
            claim_before.map(|c| (c.id, c.state))
        );
        assert!(launch.is_none(), "a review is not a launch");
        assert!(open, "the session goes on");
        let _ = fs::remove_dir_all(&root);
    }
}
