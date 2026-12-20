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
            Agent::Antigravity | Agent::OpenCode => unreachable!("no mock endpoint"),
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

async fn exercise(from: Agent, to: Agent) {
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
    let source = ModelServer::start(1).await;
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
        run_tool(command.current_dir(&repo).arg("Edit limit-test.txt."), from);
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
    let local = Arc::new(StoreLocal::new(store, system_now));
    let started = start_local(
        local.clone(),
        &folders,
        &api::local::ContinueStart::Stop {
            stop: stop.id.clone(),
            with: api::Word(to),
            model: None,
            effort: None,
        },
        system_now(),
    )
    .unwrap();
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
