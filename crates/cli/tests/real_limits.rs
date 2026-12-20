//! Mac bench only. The bench supplies headless tool entry points on PATH and restricts
//! each child to a disposable home and the loopback provider. Never use a signed-in home.
use local_core::{continue_work::start_local, daemon::system_now, stored::StoreLocal};
use rules::{
    session::{Agent, PauseReason, SessionWord},
    stop::{StopKind, StopState},
};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};
use testkit::model_server::ModelServer;

struct Home(PathBuf);
impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
impl Home {
    fn command(&self, program: impl AsRef<std::ffi::OsStr>, url: &str) -> Command {
        let bin = std::env::var("RONDUN_BENCH_BIN").expect("run from the isolated tool bench");
        let mut c = Command::new(program);
        c.current_dir(&self.0)
            .env_clear()
            .stdin(Stdio::null())
            .env("PATH", format!("{bin}:/usr/bin:/bin:/usr/sbin:/sbin"))
            .env("HOME", &self.0)
            .env("USERPROFILE", &self.0)
            .env("TMPDIR", &self.0)
            .env("SHELL", "/bin/bash")
            .env("LANG", "en_US.UTF-8")
            .env("USER", "tester")
            .env("RONDUN_HOME", self.0.join(".rondun"))
            .env("CODEX_HOME", self.0.join(".codex"))
            .env("GROK_HOME", self.0.join(".grok"))
            .env("CLAUDE_CONFIG_DIR", self.0.join(".claude"))
            .env("CLAUDE_CODE_TMPDIR", &self.0)
            .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
            .env("ANTHROPIC_BASE_URL", url)
            .env("ANTHROPIC_API_KEY", "mock")
            .env("OPENCODE_DISABLE_AUTOUPDATE", "true")
            .env("OPENCODE_DISABLE_MODELS_FETCH", "true")
            .env("OPENCODE_DISABLE_LSP_DOWNLOAD", "true")
            .env("RONDUN_MOCK_PORT", url.rsplit_once(':').unwrap().1);
        c
    }

    // Antigravity has no loopback endpoint. Replay its hook shapes in this
    // checkout, through the same binary the real tools use.
    fn antigravity(&self, repo: &Path, last: &str) -> PathBuf {
        let mut script = String::from("#!/bin/sh\nset -eu\n");
        for name in ["session-start", last] {
            let sample = testkit::hooks::sample(&format!("antigravity/{name}"));
            let session = sample.expect["session"].as_str().unwrap();
            let input = String::from_utf8(sample.input)
                .unwrap()
                .replace("/Users/someone/work/shop", repo.to_str().unwrap())
                .replace("/Users/someone", self.0.to_str().unwrap())
                .replace(session, "mock-agy");
            fs::write(self.0.join(name), input).unwrap();
            script.push_str(&format!("ANTIGRAVITY_CONVERSATION_ID=mock-agy \"$RONDUN_HOME/bin/rondun\" hook {} --agent antigravity < \"$HOME/{name}\"\n",sample.event_arg));
        }
        let path = self.0.join("agy");
        fs::write(&path, script).unwrap();
        platform::set_executable(&path, true).unwrap();
        path
    }

    /// Returns the tool's version line, for the bench's results.
    fn connect(&self, agent: Agent, repo: &Path, url: &str) -> String {
        let name = match agent {
            Agent::Codex => {
                fs::write(self.0.join(".codex/config.toml"),format!("model_provider=\"mock\"\nmodel=\"gpt-5\"\n[model_providers.mock]\nname=\"mock\"\nbase_url=\"{url}/v1\"\nwire_api=\"responses\"\n[projects.\"{}\"]\ntrust_level=\"trusted\"\n",repo.display())).unwrap();
                "codex"
            }
            Agent::Cursor => {
                fs::write(self.0.join(".grok/config.toml"),format!("[model.mock]\nbase_url=\"{url}/v1\"\napi_key=\"mock\"\nmodel=\"grok-4.7\"\n")).unwrap();
                "grok-build"
            }
            Agent::ClaudeCode => "claude-code",
            Agent::OpenCode => {
                opencode_home(&self.0, url);
                "opencode"
            }
            Agent::Antigravity => unreachable!("no mock endpoint"),
        };
        let output = self
            .command(self.0.join(".rondun/bin/rondun"), url)
            .args(["connect", name, "--yes"])
            .output()
            .unwrap();
        let info = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && !info.contains("Could not auto-approve"),
            "{info}"
        );
        let version = self
            .command(checkpoint::launch::program(agent), url)
            .arg("--version")
            .output()
            .unwrap();
        assert!(version.status.success());
        let version = String::from_utf8_lossy(&version.stdout).trim().to_owned();
        eprintln!("{version}");
        version
    }
}

/// OpenCode's settings in the throwaway home: the loopback provider (its small model named
/// `title`, which the provider answers with a title), every tool allowed as many people set it,
/// and the plugin's package from the npm prefix the bench names, with its lock file: without it
/// OpenCode installs the package again at each start, from the network.
fn opencode_home(home: &Path, url: &str) {
    let prefix = PathBuf::from(
        std::env::var("RONDUN_OPENCODE_PREFIX").expect("use scripts/opencode-bench.sh"),
    );
    let config = home.join(".config/opencode");
    fs::create_dir_all(&config).unwrap();
    let model =
        serde_json::json!({"name":"m1","tool_call":true,"limit":{"context":200000,"output":1000}});
    let settings = serde_json::json!({
        "model": "stub/m1", "small_model": "stub/title", "enabled_providers": ["stub"],
        "autoupdate": false, "share": "disabled", "permission": "allow",
        "provider": {"stub": {"npm": "@ai-sdk/openai-compatible", "name": "stub",
            "options": {"baseURL": format!("{url}/v1"), "apiKey": "mock"},
            "models": {"m1": model, "title": model}}},
    });
    fs::write(config.join("opencode.json"), settings.to_string()).unwrap();
    let modules = prefix.join("node_modules");
    let plugin: serde_json::Value = serde_json::from_slice(
        &fs::read(modules.join("@opencode-ai/plugin/package.json")).unwrap(),
    )
    .unwrap();
    fs::write(
        config.join("package.json"),
        serde_json::json!({"dependencies":{"@opencode-ai/plugin": plugin["version"]}}).to_string(),
    )
    .unwrap();
    fs::copy(
        prefix.join("package-lock.json"),
        config.join("package-lock.json"),
    )
    .unwrap();
    copy_tree(&modules, &config.join("node_modules"));
    // The hook's `rondun checkpoint save` runs `opencode export` inside the bench's sandbox,
    // where the bench's own folder can't be read: it finds this one in ~/.local/bin.
    let shim = home.join(".local/bin/opencode");
    fs::create_dir_all(shim.parent().unwrap()).unwrap();
    let binary = modules.join("opencode-darwin-arm64/bin/opencode");
    fs::write(
        &shim,
        format!("#!/bin/sh\nexec '{}' \"$@\"\n", binary.display()),
    )
    .unwrap();
    platform::set_executable(&shim, true).unwrap();
}

/// Copies a folder, leaving out OpenCode's binary packages.
fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for e in fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let name = e.file_name();
        if name.to_string_lossy().starts_with("opencode-") {
            continue;
        }
        let kind = e.file_type().unwrap();
        if kind.is_dir() {
            copy_tree(&e.path(), &to.join(&name));
        } else if kind.is_symlink() {
            platform::make_link(&fs::read_link(e.path()).unwrap(), &to.join(&name)).unwrap();
        } else {
            fs::copy(e.path(), to.join(&name)).unwrap();
        }
    }
}

/// The launch must not swap the tool's home or settings: it runs with the same
/// sign-in, configuration and hooks as when the person starts it.
fn keeps_normal_settings(script: &str) {
    for line in script.lines() {
        for var in [
            "HOME",
            "CODEX_HOME",
            "GROK_HOME",
            "CLAUDE_CONFIG_DIR",
            "XDG_CONFIG_HOME",
        ] {
            assert!(
                !line.starts_with(&format!("export {var}=")) && !line.contains(&format!(" {var}=")),
                "start.sh replaces {var}: {line}"
            );
        }
        if line.starts_with("exec ") {
            for flag in [
                " -c ",
                " --config",
                " --settings",
                " --profile",
                " --model ",
            ] {
                assert!(!line.contains(flag), "start.sh overrides settings: {line}");
            }
        }
    }
}

/// One line per pair: tools, versions, and minutes from the stop to the next tool's
/// first tool call. The bench sets RONDUN_BENCH_RESULTS to collect them.
fn record(from: Agent, to: Agent, versions: [&str; 2], minutes: f64) {
    let line = format!(
        "{}\t{}\t{}\t{}\t{minutes:.2}\n",
        checkpoint::launch::program(from),
        checkpoint::launch::program(to),
        versions[0],
        versions[1]
    );
    eprint!("limit-result\t{line}");
    if let Ok(file) = std::env::var("RONDUN_BENCH_RESULTS") {
        use std::io::Write;
        let mut f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(file)
            .unwrap();
        f.write_all(line.as_bytes()).unwrap();
    }
}

fn run_tool(c: &mut Command, agent: Agent) {
    let timeout = if agent == Agent::Cursor { 180 } else { 60 };
    let start = Instant::now();
    let mut child = c.spawn().unwrap();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > Duration::from_secs(timeout) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("{agent:?} timed out");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Runs a tool until rondun's store has a stop open, then stops the tool.
fn run_until_stopped(c: &mut Command, folders: &platform::Folders) {
    let start = Instant::now();
    let mut child = c.spawn().unwrap();
    let file = folders.data().join(store::FILE_NAME);
    let stopped = || {
        let mut store = store::Store::open(&file).ok()?;
        let now = system_now();
        store.sweep_stops(now).ok()?;
        Some(!store.open_stops(now).ok()?.is_empty())
    };
    while stopped() != Some(true) {
        assert!(
            child.try_wait().unwrap().is_none(),
            "the tool ended without a stop"
        );
        if start.elapsed() > Duration::from_secs(60) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("no stop within a minute");
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// A disposable home with rondun installed and a repository with one commit.
struct Bench {
    home: Home,
    repo: PathBuf,
    folders: platform::Folders,
    source: ModelServer,
}

async fn bench(source: ModelServer) -> Bench {
    assert_eq!(std::env::var("RONDUN_REAL_TOOLS").as_deref(), Ok("1"));
    let root = Path::new(&std::env::var("RONDUN_BENCH_BIN").expect("use the Mac bench"))
        .parent()
        .unwrap()
        .join(format!("rn-limit-{}", store::new_id()));
    fs::create_dir(&root).unwrap();
    let home = Home(root);
    platform::make_private_dir(&home.0).unwrap();
    let repo = home.0.join("shop");
    for dir in ["shop", ".claude", ".codex", ".grok", ".rondun/bin"] {
        fs::create_dir_all(home.0.join(dir)).unwrap();
    }
    fs::write(home.0.join("CANARY"), store::new_id()).unwrap();
    let folders = platform::Folders::resolve(
        platform::Os::current(),
        &platform::Vars {
            home: Some(home.0.clone()),
            rondun_home: Some(home.0.join(".rondun")),
            ..Default::default()
        },
    )
    .unwrap();
    folders.create().unwrap();
    fs::copy(env!("CARGO_BIN_EXE_rondun"), folders.command()).unwrap();
    for args in [
        &["init", "-q"][..],
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "first",
            "--allow-empty",
        ],
    ] {
        assert!(
            home.command("git", &source.url)
                .current_dir(&repo)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }
    fs::write(
        repo.join("limit-test.sh"),
        "echo \"$1\" >> limit-test.txt\n",
    )
    .unwrap();
    Bench {
        home,
        repo,
        folders,
        source,
    }
}

async fn exercise(from: Agent, to: Agent) {
    let Bench {
        home,
        repo,
        folders,
        source,
    } = bench(ModelServer::start(1).await).await;
    let sample = "recorded sample".to_owned();
    let from_version = if from == Agent::Antigravity {
        let script = home.antigravity(&repo, "stop-error-quota");
        assert!(
            home.command(script, &source.url)
                .current_dir(&repo)
                .status()
                .unwrap()
                .success()
        );
        sample.clone()
    } else {
        let version = home.connect(from, &repo, &source.url);
        let mut command = home.command(checkpoint::launch::program(from), &source.url);
        if from == Agent::Codex {
            command.args(["--sandbox", "workspace-write"]);
        }
        command.current_dir(&repo);
        if from == Agent::OpenCode {
            // OpenCode waits out the limit by itself, an hour here: it is stopped while it
            // waits, as a person would leave it.
            run_until_stopped(command.args(["run", "Edit limit-test.txt."]), &folders);
        } else {
            run_tool(command.arg("Edit limit-test.txt."), from);
        }
        assert!(repo.join("limit-test.txt").is_file(), "missing mock edit");
        version
    };
    let mut store = store::Store::open(&folders.data().join(store::FILE_NAME)).unwrap();
    let now = system_now();
    store.sweep_stops(now).unwrap();
    let stops = store.open_stops(now).unwrap();
    assert_eq!(stops.len(), 1, "{stops:?}");
    let stop = &stops[0];
    assert_eq!(stop.kind.known(), Some(StopKind::Limit));
    let session = store.session(stop.session.as_str(), now).unwrap();
    assert_eq!(session.word, SessionWord::Stopped);
    assert_eq!(session.pause_reason, Some(PauseReason::RateLimit));
    if from == Agent::OpenCode {
        // From the provider's `retry-after`.
        let resets = session.limit_resets_at.expect("the reset").0 - now.0;
        assert!((3_500_000..=3_600_000).contains(&resets), "{resets}");
    }
    let local = Arc::new(StoreLocal::new(store, system_now));
    let continuing = &api::local::ContinueStart::Stop {
        stop: stop.id.clone(),
        with: api::Word(to),
        model: None,
        effort: None,
    };
    // The stop's own checkpoint may still be saving (OpenCode's is printed with `opencode
    // export`): continuing waits for it, as a person trying again would.
    let waited = Instant::now();
    let started = loop {
        match start_local(local.clone(), &folders, continuing, system_now()) {
            Err((refusal, _))
                if refusal.code == rules::Code::Unavailable
                    && waited.elapsed() < Duration::from_secs(30) =>
            {
                std::thread::sleep(Duration::from_millis(200))
            }
            started => break started.unwrap(),
        }
    };
    let folder = Path::new(&started.folder);
    assert_eq!(folder, platform::canonical_path(&repo).unwrap());
    let target = ModelServer::completing().await;
    fs::write(
        folder.join("limit-test.sh"),
        "echo \"$1\" >> limit-test.txt\n",
    )
    .unwrap();
    let to_version = if to == Agent::Antigravity {
        home.antigravity(folder, "post-tool-use-write-file");
        sample
    } else {
        home.connect(to, folder, &target.url)
    };
    let script = fs::read_to_string(&started.script).unwrap();
    assert!(!script.contains("sandbox-exec") && !script.contains("RONDUN_FENCE_SOCKET"));
    assert!(script.contains("export RONDUN_TAKEOVER="));
    keeps_normal_settings(&script);
    if to == Agent::Codex {
        assert!(script.contains("--sandbox workspace-write"));
    }

    run_tool(
        home.command(&started.script, &target.url)
            .env(
                "PATH",
                format!(
                    "{}:{}:/usr/bin:/bin:/usr/sbin:/sbin",
                    home.0.display(),
                    std::env::var("RONDUN_BENCH_BIN").unwrap()
                ),
            )
            .current_dir(folder),
        to,
    );
    local.with(|db, t| {
        assert_eq!(
            db.session(&session.id, t).unwrap().word,
            SessionWord::TakenOver
        );
        assert_eq!(
            db.stop(stop.id.as_str(), t).unwrap().state.known(),
            Some(StopState::Continued)
        );
        let launch = db.launch(started.launch.as_str(), t).unwrap();
        let next = db.session(launch.session.as_deref().unwrap(), t).unwrap();
        assert_eq!(next.agent, to);
        let first_tool = launch.first_tool_at.expect("missing AfterTools").0;
        assert!(first_tool >= stop.stopped_at.0);
        let minutes = (first_tool - stop.stopped_at.0) as f64 / 60_000.0;
        record(from, to, [&from_version, &to_version], minutes);
    });
}

/// OpenCode handed over from its open session, without a stop (`opencode_limit_to_*` hand it
/// over from a usage limit). Its conversation comes from `opencode export` at each checkpoint; with
/// `missing`, OpenCode's database and the kept export are gone before the last checkpoint, and
/// the next tool is told the conversation couldn't be exported.
async fn from_opencode(to: Agent, missing: bool) {
    let Bench {
        home,
        repo,
        folders,
        source,
    } = bench(ModelServer::completing().await).await;
    let from_version = home.connect(Agent::OpenCode, &repo, &source.url);
    run_tool(
        home.command(checkpoint::launch::program(Agent::OpenCode), &source.url)
            .current_dir(&repo)
            .args(["run", "Edit limit-test.txt."]),
        Agent::OpenCode,
    );
    assert!(repo.join("limit-test.txt").is_file(), "missing mock edit");
    let mut store = store::Store::open(&folders.data().join(store::FILE_NAME)).unwrap();
    let now = system_now();
    let canonical = platform::canonical_path(&repo).unwrap();
    let (repository, _) = store
        .find_repository_by_folder(canonical.to_str().unwrap(), now)
        .unwrap()
        .expect("the repository is known");
    let sessions = store.open_sessions(&repository.id, now).unwrap();
    assert_eq!(sessions.len(), 1, "{sessions:?}");
    let session = sessions[0].clone();
    assert_eq!(session.agent, Agent::OpenCode);
    assert!(rules::session::conversation_id_ok(
        Agent::OpenCode,
        &session.external_id
    ));
    let shelf = checkpoint::shelf::Shelf::new(folders.checkpoints());
    // The hook saves after the edit and at the turn's end, each in a process of its own: wait
    // until the newest checkpoint stays the same for two seconds.
    let waited = Instant::now();
    let mut last: Option<(i64, Instant)> = None;
    let kept = loop {
        let newest = shelf.newest(&session.id, system_now());
        match (&newest, last) {
            (Some(n), Some((seq, since)))
                if n.facts.seq == seq && since.elapsed() > Duration::from_secs(2) =>
            {
                break newest.unwrap();
            }
            (Some(n), Some((seq, _))) if n.facts.seq == seq => {}
            (Some(n), _) => last = Some((n.facts.seq, Instant::now())),
            (None, _) => {}
        }
        assert!(waited.elapsed() < Duration::from_secs(60), "no checkpoint");
        std::thread::sleep(Duration::from_millis(200));
    };
    let printed = folders
        .checkpoints()
        .join(&session.id)
        .join(checkpoint::shelf::TOOL_CONVERSATION_FILE);
    assert_eq!(kept.facts.transcript.as_deref(), printed.to_str());
    let conversation = checkpoint::transcript::read(Agent::OpenCode, &printed).unwrap();
    assert!(!conversation.entries.is_empty());
    if missing {
        fs::remove_dir_all(home.0.join(".local/share/opencode")).unwrap();
        fs::remove_file(&printed).unwrap();
        fs::write(repo.join("later.txt"), "later\n").unwrap();
        let output = home
            .command(folders.command(), &source.url)
            .current_dir(&repo)
            .args(["checkpoint", "save", "--session", &session.id])
            .args(["--agent", "opencode"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let why = String::from_utf8_lossy(&output.stderr);
        assert!(why.contains("OpenCode's conversation wasn't kept"), "{why}");
        let newest = shelf.newest(&session.id, system_now()).unwrap();
        assert!(newest.facts.seq > kept.facts.seq, "{output:?}");
        assert!(newest.facts.transcript.is_none());
    }
    let local = Arc::new(StoreLocal::new(store, system_now));
    let started = start_local(
        local.clone(),
        &folders,
        &api::local::ContinueStart::Session {
            session: api::SessionId(session.id.clone()),
            with: api::Word(to),
            model: None,
            effort: None,
        },
        system_now(),
    )
    .unwrap();
    let folder = Path::new(&started.folder);
    let handoff = folder.join(checkpoint::handover::DIR);
    let told = fs::read_to_string(handoff.join("conversation.md")).unwrap();
    let summary = fs::read_to_string(handoff.join("summary.md")).unwrap();
    if missing {
        assert!(told.contains("Not available"), "{told}");
        assert!(
            summary.contains("OpenCode's conversation couldn't be exported"),
            "{summary}"
        );
    } else {
        assert!(told.contains("Edit limit-test.txt."), "{told}");
        assert!(told.contains("limit-test.txt"), "{told}");
    }
    let target = ModelServer::completing().await;
    let to_version = home.connect(to, folder, &target.url);
    let script = fs::read_to_string(&started.script).unwrap();
    assert!(script.contains("export RONDUN_TAKEOVER="));
    keeps_normal_settings(&script);
    let begun = system_now();
    run_tool(
        home.command(&started.script, &target.url)
            .current_dir(folder),
        to,
    );
    local.with(|db, t| {
        assert_eq!(
            db.session(&session.id, t).unwrap().word,
            SessionWord::TakenOver
        );
        let launch = db.launch(started.launch.as_str(), t).unwrap();
        let next = db.session(launch.session.as_deref().unwrap(), t).unwrap();
        assert_eq!(next.agent, to);
        let first_tool = launch.first_tool_at.expect("missing AfterTools").0;
        assert!(first_tool >= begun.0);
        if !missing {
            record(Agent::OpenCode, to, [&from_version, &to_version], 0.0);
        }
    });
}

/// Resume reopens the same OpenCode conversation (`--session`), and a review can't edit even
/// when the repository's OpenCode settings allow it. The bench runs both headless: `--session`
/// and `--agent plan --prompt` go to `opencode run`.
async fn opencode_resume_and_review() {
    let Bench {
        home,
        repo,
        folders,
        source,
    } = bench(ModelServer::completing().await).await;
    home.connect(Agent::OpenCode, &repo, &source.url);
    let opencode = || home.command(checkpoint::launch::program(Agent::OpenCode), &source.url);
    run_tool(
        opencode()
            .current_dir(&repo)
            .args(["run", "Edit limit-test.txt."]),
        Agent::OpenCode,
    );
    let mut store = store::Store::open(&folders.data().join(store::FILE_NAME)).unwrap();
    let now = system_now();
    let canonical = platform::canonical_path(&repo).unwrap();
    let (repository, _) = store
        .find_repository_by_folder(canonical.to_str().unwrap(), now)
        .unwrap()
        .expect("the repository is known");
    let sessions = store.open_sessions(&repository.id, now).unwrap();
    assert_eq!(sessions.len(), 1, "{sessions:?}");
    let session = sessions[0].clone();
    // What the person typed in this conversation, from OpenCode's own export.
    let typed = || {
        let out = home.0.join("export.json");
        let file = fs::File::create(&out).unwrap();
        assert!(
            opencode()
                .current_dir(&repo)
                .args(["export", "--pure", &session.external_id])
                .stdout(file)
                .status()
                .unwrap()
                .success()
        );
        let t = checkpoint::transcript::opencode(&fs::read_to_string(&out).unwrap()).unwrap();
        t.entries
            .into_iter()
            .filter_map(|e| match e {
                // `opencode run` quotes an argument that has a space.
                checkpoint::transcript::Entry::User { text, .. } => {
                    Some(text.trim_matches('"').to_owned())
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(typed(), ["Edit limit-test.txt."]);

    let script = home.0.join("resume.sh");
    checkpoint::launch::resume(
        Agent::OpenCode,
        &repo,
        &session.external_id,
        &[],
        script.clone(),
        None,
    )
    .unwrap();
    let text = fs::read_to_string(&script).unwrap();
    assert!(
        text.contains(&format!("--session {}", session.external_id)),
        "{text}"
    );
    keeps_normal_settings(&text);
    run_tool(
        home.command(&script, &source.url).current_dir(&repo),
        Agent::OpenCode,
    );
    let now = system_now();
    let after = store.open_sessions(&repository.id, now).unwrap();
    assert_eq!(
        after.len(),
        1,
        "a resume started another conversation: {after:?}"
    );
    assert_eq!(after[0].id, session.id);
    assert_eq!(typed(), ["Edit limit-test.txt.", "Continue."]);

    // The repository's settings let the plan agent edit and run commands. (A `.opencode`
    // folder would also do, but OpenCode installs its plugin package there from the network.)
    let allow = r#"{"agent":{"plan":{"permission":{"edit":"allow","bash":"allow"}}}}"#;
    fs::write(repo.join("opencode.json"), allow).unwrap();
    fs::remove_file(repo.join("limit-test.txt")).unwrap();
    let review = checkpoint::launch::review(Agent::OpenCode, &repo, "Review it.", None).unwrap();
    let text = fs::read_to_string(&review.script).unwrap();
    assert!(text.contains("OPENCODE_CONFIG_CONTENT="), "{text}");
    // A provider of its own, which asks for one write.
    let reviewer = ModelServer::completing().await;
    let settings = home.0.join(".config/opencode/opencode.json");
    let text = fs::read_to_string(&settings).unwrap();
    fs::write(&settings, text.replace(&source.url, &reviewer.url)).unwrap();
    run_tool(
        home.command(&review.script, &reviewer.url)
            .current_dir(&repo),
        Agent::OpenCode,
    );
    assert!(
        !repo.join("limit-test.txt").exists(),
        "the review wrote a file"
    );
    let reviews = store.open_sessions(&repository.id, system_now()).unwrap();
    assert_eq!(reviews.len(), 2, "the review didn't run: {reviews:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires the isolated Mac bench with RONDUN_REAL_TOOLS=1"]
async fn opencode_resumes_and_reviews() {
    opencode_resume_and_review().await;
}

macro_rules! case {
    ($name:ident,$from:ident,$to:ident) => {
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        #[ignore = "requires the isolated Mac bench with RONDUN_REAL_TOOLS=1"]
        async fn $name() {
            exercise(Agent::$from, Agent::$to).await;
        }
    };
}
case!(codex_to_claude, Codex, ClaudeCode);
case!(codex_to_grok, Codex, Cursor);
case!(claude_to_codex, ClaudeCode, Codex);
case!(claude_to_grok, ClaudeCode, Cursor);
case!(grok_to_codex, Cursor, Codex);
case!(grok_to_claude, Cursor, ClaudeCode);

case!(codex_to_agy_sample, Codex, Antigravity);
case!(grok_to_agy_sample, Cursor, Antigravity);
case!(claude_to_agy_sample, ClaudeCode, Antigravity);
case!(agy_sample_to_codex, Antigravity, Codex);
case!(agy_sample_to_claude, Antigravity, ClaudeCode);
case!(agy_sample_to_grok, Antigravity, Cursor);

case!(claude_to_opencode, ClaudeCode, OpenCode);
case!(codex_to_opencode, Codex, OpenCode);
case!(opencode_limit_to_claude, OpenCode, ClaudeCode);
case!(opencode_limit_to_codex, OpenCode, Codex);

macro_rules! from_opencode {
    ($name:ident,$to:ident,$missing:expr) => {
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        #[ignore = "requires the isolated Mac bench with RONDUN_REAL_TOOLS=1"]
        async fn $name() {
            from_opencode(Agent::$to, $missing).await;
        }
    };
}
from_opencode!(opencode_to_claude, ClaudeCode, false);
from_opencode!(opencode_to_codex, Codex, false);
from_opencode!(
    opencode_without_its_conversation_to_claude,
    ClaudeCode,
    true
);
