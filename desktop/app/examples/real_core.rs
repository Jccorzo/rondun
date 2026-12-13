//! The app against the real core, drawn off screen: `agent-sync core` runs with a temporary
//! `AGENT_SYNC_HOME` and `HOME`, the app's link, model and wiring talk to it over its socket or
//! pipe, a few recorded hook events make sessions, and each main screen is saved as a PNG with
//! GPUI's headless renderer, in light and dark.
//!
//! ```sh
//! cargo build -p cli
//! AGENT_SYNC_BIN=target/debug/agent-sync \
//!   cargo run -p desktop --features test-support,hot-ui --example real_core -- docs/screens
//! ```
//!
//! Nothing outside the temporary folder is read or written: the tools' settings files are under
//! its `HOME`, and the folder is deleted at the end.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use desktop::wire;
use desktop_link::{Core, Link, LinkEvent};
use desktop_model::app::{Screen, Section};
use desktop_model::review::Review;
use desktop_model::{AppModel, Msg};
use desktop_views::{Action, Root, UiCallback, brand};
use gpui_kit::component::ThemeMode;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, HeadlessAppContext, px, size};
use rules::session::Agent;

/// A temporary world: the core's folder, a home with the tools' files, and one repository.
struct World {
    dir: PathBuf,
    bin: PathBuf,
    core: Option<Child>,
}

impl World {
    fn new(bin: PathBuf) -> World {
        let dir = std::env::temp_dir().join(format!("as-real-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let repo = dir.join("shop");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(repo.join("src")).unwrap();
        std::fs::write(
            repo.join(".git/config"),
            "[remote \"origin\"]\n\turl = git@github.com:acme/shop.git\n",
        )
        .unwrap();
        // Two tools "installed": a program on the PATH and its settings folder.
        let tools = dir.join("tools");
        std::fs::create_dir_all(&tools).unwrap();
        for name in ["claude", "agy"] {
            let p = tools.join(name);
            std::fs::write(&p, "#!/bin/sh\nexit 0\n").unwrap();
            make_runnable(&p);
        }
        std::fs::create_dir_all(dir.join(".claude")).unwrap();
        std::fs::create_dir_all(dir.join(".gemini")).unwrap();
        World {
            dir,
            bin,
            core: None,
        }
    }

    fn home(&self) -> PathBuf {
        self.dir.join("as")
    }

    fn env(&self, cmd: &mut Command) {
        cmd.env_clear()
            .envs(
                [
                    "SystemRoot",
                    "SYSTEMROOT",
                    "TEMP",
                    "TMP",
                    "USERPROFILE",
                    "LOCALAPPDATA",
                ]
                .iter()
                .filter_map(|k| Some((*k, std::env::var(k).ok()?))),
            )
            .env("AGENT_SYNC_HOME", self.home())
            .env("AGENT_SYNC_SECRETS", "file")
            .env("HOME", &self.dir)
            .env("PATH", self.dir.join("tools"));
    }

    fn folders(&self) -> platform::Folders {
        let mut vars = platform::Vars::from_process().unwrap();
        vars.agent_sync_home = Some(self.home());
        vars.home = Some(self.dir.clone());
        platform::Folders::resolve(platform::Os::current(), &vars).unwrap()
    }

    /// Starts `agent-sync core` and waits until it answers.
    fn start_core(&mut self) -> platform::CoreAddress {
        let mut cmd = Command::new(&self.bin);
        cmd.arg("core");
        self.env(&mut cmd);
        let log = std::fs::File::create(self.dir.join("core.log")).unwrap();
        cmd.stdout(Stdio::null()).stderr(log);
        self.core = Some(cmd.spawn().expect("start agent-sync core"));
        let address = self.folders().core_address().clone();
        let start = Instant::now();
        while platform::socket::connect_blocking(&address).is_err() {
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "the core didn't start: {}",
                std::fs::read_to_string(self.dir.join("core.log")).unwrap_or_default()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        address
    }

    /// Runs `agent-sync <args>` in this world's repository, as a person would.
    fn cli(&self, args: &[&str]) {
        let mut cmd = Command::new(&self.bin);
        cmd.args(args).current_dir(self.dir.join("shop"));
        self.env(&mut cmd);
        let o = cmd.output().unwrap();
        println!(
            "agent-sync {}: {}\n{}{}",
            args.join(" "),
            o.status,
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        );
    }

    /// Runs one recorded hook event, with its folder moved into this world's repository.
    fn hook(&self, name: &str, session: &str) {
        let s = testkit::hooks::sample(name);
        let root = self.dir.join("shop").to_string_lossy().into_owned();
        let old = s.expect["session"].as_str().unwrap_or_default().to_owned();
        let input = String::from_utf8(s.input.clone())
            .unwrap()
            .replace("/Users/someone/work/shop", &root)
            .replace(&old, session);
        let mut cmd = Command::new(&self.bin);
        cmd.args(["hook", &s.event_arg, "--agent", &s.agent_flag]);
        self.env(&mut cmd);
        for (k, v) in &s.env {
            cmd.env(
                k,
                v.replace("/Users/someone/work/shop", &root)
                    .replace(&old, session),
            );
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        use std::io::Write as _;
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let status = child.wait().unwrap();
        println!("hook {name}: {status}");
    }
}

impl Drop for World {
    fn drop(&mut self) {
        if let Some(mut c) = self.core.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        if std::env::var_os("KEEP").is_none() {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

#[cfg(unix)]
fn make_runnable(p: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(not(unix))]
fn make_runnable(_: &Path) {}

/// The app's loop without a window: link events into the model, its requests out.
struct App {
    model: AppModel,
    link: Link,
    events: Receiver<LinkEvent>,
}

impl App {
    fn send(&mut self, msg: Msg) {
        let outs = self.model.update(msg);
        let _ = wire::send(&self.link, outs);
    }

    /// Pumps events until `done` holds and nothing waits, or 15 seconds pass.
    fn settle(&mut self, what: &str, done: impl Fn(&AppModel) -> bool) {
        let start = Instant::now();
        loop {
            let now = desktop::now();
            while let Ok(e) = self.events.try_recv() {
                self.send(wire::msg(e, now));
            }
            if done(&self.model) && self.model.pending() == 0 {
                return;
            }
            if start.elapsed() > Duration::from_secs(15) {
                println!("{what}: not reached in 15 s; drawn as it is");
                return;
            }
            self.send(Msg::Tick { now });
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

fn shoot(cx: &mut HeadlessAppContext, model: &AppModel, out: &Path, name: &str) {
    let now = desktop::now();
    let (shell, screen) = (model.shell_props(), model.screen_props(now));
    let window: AnyWindowHandle = cx
        .open_window(
            size(px(brand::WINDOW_W), px(brand::WINDOW_H)),
            move |window, cx| {
                let view = cx.new(|_| Root::new(shell, screen, UiCallback::<Action>::noop()));
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            },
        )
        .expect("the window opens headless")
        .into();
    for (mode, suffix) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
        cx.update_window(window, |_, window, cx| {
            brand::set_mode(mode, Some(window), cx)
        })
        .unwrap();
        for _ in 0..4 {
            cx.advance_clock(Duration::from_millis(100));
            cx.run_until_parked();
            cx.update_window(window, |_, window, cx| window.render_frame(cx))
                .unwrap();
        }
        let image = cx
            .capture_screenshot(window)
            .expect("offscreen rendering is available");
        let file = out.join(format!("{name}-{suffix}.png"));
        image.save(&file).expect("write the picture");
        println!("{}", file.display());
    }
    cx.update_window(window, |_, window, _| window.remove_window())
        .unwrap();
}

/// Files against the real core: the repository's project, a file put in its folder, the
/// folder removed by hand, and "Put the files back".
fn files(world: &World, app: &mut App, cx: &mut HeadlessAppContext, out: &Path) {
    // The repository's project, as `agent-sync files project` makes it.
    world.cli(&["files", "project", "shop"]);
    app.send(Msg::Show {
        section: Section::Files,
        now: desktop::now(),
    });
    app.settle("files", |m| !m.files.views().is_empty());
    let Some(view) = app.model.files.views().first().cloned() else {
        println!("files: the core lists no project; Files not drawn");
        return;
    };
    let (project, folder) = (view.project.id.clone(), PathBuf::from(&view.folder));
    println!(
        "files: project {} in {}",
        view.project.name,
        folder.display()
    );
    let note = folder.join("notes").join("idea.md");
    std::fs::create_dir_all(note.parent().unwrap()).unwrap();
    std::fs::write(&note, "# An idea\n\nKept outside git.\n").unwrap();
    app.send(Msg::OpenProject {
        project: project.clone(),
        now: desktop::now(),
    });
    // The core scans every few seconds and leaves a file alone until it has settled.
    let found = |m: &AppModel| {
        m.files
            .files(&m.files.views()[0].project.id)
            .iter()
            .any(|f| f.path == "notes/idea.md")
    };
    for _ in 0..4 {
        if found(&app.model) {
            break;
        }
        world.cli(&["files", "sync"]);
        app.settle("a file in the folder", found);
    }
    shoot(cx, &app.model, out, "real-files-project");
    app.send(Msg::Show {
        section: Section::Files,
        now: desktop::now(),
    });
    app.settle("files", |_| true);
    shoot(cx, &app.model, out, "real-files");

    // The folder removed by hand: nothing is deleted for the team; the person decides.
    std::fs::remove_dir_all(&folder).unwrap();
    let missing = |m: &AppModel| {
        m.files
            .views()
            .first()
            .is_some_and(|v| v.folder_state.known() == Some(rules::project::FolderState::Missing))
    };
    for _ in 0..4 {
        if missing(&app.model) {
            break;
        }
        world.cli(&["files", "sync"]);
        app.settle("the folder missing", missing);
    }
    shoot(cx, &app.model, out, "real-files-folder-missing");
    app.send(Msg::FolderDecision {
        project,
        choice: rules::project::FolderChoice::PutBack,
        now: desktop::now(),
    });
    let back = |m: &AppModel| {
        m.files
            .views()
            .first()
            .is_some_and(|v| v.folder_state.known() == Some(rules::project::FolderState::Ok))
            && !m.files.acts.values().any(desktop_model::files::Act::busy)
    };
    app.settle("put back", back);
    let said = app.files_said();
    println!(
        "put back: folder state {:?}; {} on disk: {}; said: {said:?}",
        app.model
            .files
            .views()
            .first()
            .map(|v| v.folder_state.as_str().to_owned()),
        note.display(),
        note.exists()
    );
    shoot(cx, &app.model, out, "real-files-put-back");
}

impl App {
    /// What the Files screen says beside its buttons, if anything.
    fn files_said(&self) -> Vec<String> {
        self.model
            .files
            .acts
            .values()
            .filter_map(desktop_model::files::Act::sentence)
            .collect()
    }
}

fn main() {
    let out = std::env::args()
        .nth(1)
        .map_or_else(|| PathBuf::from("target/screens"), PathBuf::from);
    std::fs::create_dir_all(&out).expect("create the output folder");
    let bin = PathBuf::from(
        std::env::var_os("AGENT_SYNC_BIN").expect("AGENT_SYNC_BIN names the agent-sync program"),
    );
    let bin = std::fs::canonicalize(&bin).expect("AGENT_SYNC_BIN exists");
    let mut world = World::new(bin);
    let address = world.start_core();

    let (tx, events) = channel();
    let link = Link::start(Core(address), "desktop", move |e| {
        let _ = tx.send(e);
    });
    let mut app = App {
        model: AppModel::new(desktop::offset_at(desktop::now())),
        link,
        events,
    };

    let mut cx = HeadlessAppContext::with_platform(
        gpui_kit::platform::current_platform(true).text_system(),
        Arc::new(gpui_kit::assets::Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        brand::init(cx);
    });

    // First open: connected, tools read.
    app.settle("connected", |m| m.tools.data().is_some());
    app.model.welcome_if_first_open();
    // The login item isn't read here: this example never looks at the real one.
    app.send(Msg::StartAtLoginRead {
        on: Ok(false),
        write_error: None,
    });
    shoot(&mut cx, &app.model, &out, "real-welcome");

    // Tools, after "Look for tools".
    app.send(Msg::LookForTools {
        now: desktop::now(),
    });
    app.settle("tools", |m| m.tools.data().is_some());
    app.send(Msg::Show {
        section: Section::Tools,
        now: desktop::now(),
    });
    app.settle("tools", |m| m.tools.data().is_some());
    shoot(&mut cx, &app.model, &out, "real-tools");

    // The review of connecting Claude Code, against the temporary home's settings file.
    app.send(Msg::Connect {
        tool: Agent::ClaudeCode,
        now: desktop::now(),
    });
    app.settle(
        "review",
        |m| matches!(&m.screen, Screen::Review(r) if !matches!(r, Review::Loading { .. })),
    );
    shoot(&mut cx, &app.model, &out, "real-review");
    app.send(Msg::Apply {
        now: desktop::now(),
    });
    app.settle("applied", |m| !matches!(&m.screen, Screen::Review(_)));
    shoot(&mut cx, &app.model, &out, "real-connected");

    // Two sessions in the repository: one working, one stopped by a usage limit.
    let (a, b) = (
        "5b1e0000-0000-4000-8000-00000000000a",
        "5b1e0000-0000-4000-8000-00000000000b",
    );
    for name in [
        "claude-code/session-start",
        "claude-code/user-prompt-submit",
        "claude-code/pre-tool-use-edit",
    ] {
        world.hook(name, a);
    }
    for name in [
        "claude-code/session-start",
        "claude-code/user-prompt-submit",
        "claude-code/stop-failure-rate-limit",
    ] {
        world.hook(name, b);
    }
    app.send(Msg::Show {
        section: Section::Now,
        now: desktop::now(),
    });
    app.settle("now", |m| m.rows().len() >= 2);
    shoot(&mut cx, &app.model, &out, "real-now");

    // The core gives sessions their own ids: the stopped one is the row that needs you.
    if let Some(row) = app
        .model
        .rows()
        .into_iter()
        .find(|r| r.group == desktop_model::now::Group::NeedsYou)
    {
        app.send(Msg::OpenWork {
            session: row.session,
        });
        app.settle("work", |m| matches!(m.screen, Screen::Work(_)));
        shoot(&mut cx, &app.model, &out, "real-work");
    }
    app.send(Msg::Show {
        section: Section::History,
        now: desktop::now(),
    });
    app.settle("history", |_| true);
    shoot(&mut cx, &app.model, &out, "real-history");
    files(&world, &mut app, &mut cx, &out);
    println!(
        "core log:\n{}",
        std::fs::read_to_string(world.dir.join("core.log")).unwrap_or_default()
    );
}
