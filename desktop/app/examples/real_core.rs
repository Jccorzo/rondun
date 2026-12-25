//! The app against the real core, drawn off screen: `rondun core` runs with a temporary
//! `RONDUN_HOME` and `HOME`, the app's link, model and wiring talk to it over its socket or
//! pipe, a few recorded hook events make sessions, and each main screen is saved as a PNG with
//! GPUI's headless renderer, in light and dark.
//!
//! ```sh
//! cargo build -p cli
//! RONDUN_BIN=target/debug/rondun \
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
use desktop_model::plans::{PlanGestureProps, PlanMenuProps, PlanPickerBody, PlanRowProps};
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
            .env("RONDUN_HOME", self.home())
            .env("RONDUN_SECRETS", "file")
            .env("HOME", &self.dir)
            .env("PATH", self.dir.join("tools"));
    }

    fn folders(&self) -> platform::Folders {
        let mut vars = platform::Vars::from_process().unwrap();
        vars.rondun_home = Some(self.home());
        vars.home = Some(self.dir.clone());
        platform::Folders::resolve(platform::Os::current(), &vars).unwrap()
    }

    /// Starts `rondun core` and waits until it answers.
    fn start_core(&mut self) -> platform::CoreAddress {
        let mut cmd = Command::new(&self.bin);
        cmd.arg("core");
        self.env(&mut cmd);
        let log = std::fs::File::create(self.dir.join("core.log")).unwrap();
        cmd.stdout(Stdio::null()).stderr(log);
        self.core = Some(cmd.spawn().expect("start rondun core"));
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

    /// Runs `rondun <args>` in this world's repository, as a person would.
    fn cli(&self, args: &[&str]) {
        let mut cmd = Command::new(&self.bin);
        cmd.args(args).current_dir(self.dir.join("shop"));
        self.env(&mut cmd);
        let o = cmd.output().unwrap();
        println!(
            "rondun {}: {}\n{}{}",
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
    // The repository's project, as `rondun files project` makes it.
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

/// The order of plans, with real files in the project's folder. A person says what a plan waits
/// for, sees its row move, undoes it, and does what a plan waits for. Then an editor or an agent
/// was faster, and the app says why nothing was saved. Anything else than expected ends the trial.
fn plans(world: &World, app: &mut App, cx: &mut HeadlessAppContext, out: &Path) {
    let (online, mail) = ("plans/order-online.md", "plans/mail.md");
    let (hours, reader) = ("plans/opening-hours.md", "personal/plans/card-reader.md");
    let mail_text =
        "# Send a mail when the order is ready\r\n\r\n- [ ] Write the words\r\n- [ ] Send it\r\n";
    let texts = [
        (online, "# Order online\n\n- [x] Basket\n- [ ] Pay\n"),
        (mail, mail_text),
        (
            hours,
            "# Opening hours on holidays\n\n- [ ] Ask the shops\n",
        ),
        (
            reader,
            "# Pay with a card\n\nWaits for: the owner: buy the card reader\n\n- [ ] Connect it\n",
        ),
        (
            "plans/ask.md",
            "# Ask how it tasted\n\nWaits for: plans/mail.md\n\n- [ ] Ask\n",
        ),
    ];
    let view = app.model.files.views().first().cloned();
    let folder = PathBuf::from(&view.expect("the repository's project").folder);
    for (path, text) in texts {
        let at = folder.join(path);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(&at, text).unwrap();
    }
    app.send(Msg::Show {
        section: Section::Plans,
        now: desktop::now(),
    });
    let all_there = |m: &AppModel| texts.iter().all(|(path, _)| plan_row(m, path).is_some());
    for _ in 0..4 {
        if all_there(&app.model) {
            break;
        }
        world.cli(&["files", "sync"]);
        app.settle("the plans", all_there);
    }
    let text_of = |path: &str| std::fs::read_to_string(folder.join(path)).unwrap();
    assert_eq!(app.stands(mail), "Can start: Now: Write the words");
    let bought = "Needs you: Waits for you: buy the card reader";
    assert_eq!(app.stands(reader), bought);

    // A wait from the menu, and its Undo.
    app.choose(mail, "Add a wait…");
    app.pick("Order online");
    let told = "Send a mail when the order is ready now waits for Order online. [Undo]";
    assert_eq!(app.told(), told);
    let waits = "Waits: Waits for Order online, 1 of 2 done";
    assert_eq!(app.stands(mail), waits);
    let written = "# Send a mail when the order is ready\r\n\r\nWaits for: \
                   plans/order-online.md\r\n\r\n- [ ] Write the words\r\n- [ ] Send it\r\n";
    assert_eq!(text_of(mail), written);
    shoot(cx, &app.model, out, "real-plans-waits");
    app.press(Action::Undo);
    assert_eq!(text_of(mail), mail_text);
    assert_eq!(app.stands(mail), "Can start: Now: Write the words");
    assert_eq!(app.told(), "-");

    // "I did it" on the row.
    let button = plan_row(&app.model, reader).and_then(|(_, row)| row.button);
    app.press(button.expect("a button").action);
    let told = "Done: buy the card reader. Pay with a card can start. [Undo]";
    assert_eq!(app.told(), told);
    assert_eq!(app.stands(reader), "Can start: Done: buy the card reader");
    let line = "\nWaits for: nothing (done: buy the card reader)\n";
    assert!(text_of(reader).contains(line), "{}", text_of(reader));

    // While the picker is open, an agent writes the opposite wait into the other plan.
    app.choose(mail, "Add a wait…");
    let circle = "# Opening hours on holidays\n\nWaits for: plans/mail.md\n\n- [ ] Ask\n";
    std::fs::write(folder.join(hours), circle).unwrap();
    app.pick("Opening hours on holidays");
    let not = "Not saved: Send a mail when the order is ready waits for Opening hours on holidays.";
    let why = "Opening hours on holidays: already waits for this one.";
    assert_eq!(app.told(), format!("{not} {why} [Open plan] x"));
    assert_eq!(text_of(mail), mail_text);
    let now_waits = "Waits: Waits for Send a mail when the order is ready";
    assert!(
        app.stands(hours).starts_with(now_waits),
        "{}",
        app.stands(hours)
    );
    shoot(cx, &app.model, out, "real-plans-not-saved");

    // A step is ticked in the seconds in which Undo is there: nobody's text is lost.
    app.choose(mail, "Add a wait…");
    app.pick("Order online");
    let ticked = written.replace("[ ] Write", "[x] Write");
    std::fs::write(folder.join(mail), &ticked).unwrap();
    app.press(Action::Undo);
    let not = "Not saved: Send a mail when the order is ready no longer waits for Order online.";
    let told = app.told();
    assert!(
        told.starts_with(&format!("{not} The plan was changed at ")),
        "{told}"
    );
    println!("{told}");
    assert_eq!(text_of(mail), ticked);

    // An editor renames the plan while its menu is open.
    app.press(Action::CloseUndoLine);
    let menu = app.menu(hours);
    std::fs::rename(folder.join(hours), folder.join("plans/holidays.md")).unwrap();
    app.press(line_of(
        &menu,
        "Remove wait for Send a mail when the order is ready",
    ));
    let not = "Not saved: Opening hours on holidays no longer waits for Send a mail when the \
               order is ready.";
    let told = app.told();
    assert_eq!(told, format!("{not} This plan was moved or renamed. x"));
    println!("plans: each step as expected");
}

/// A plan's row on the Plans screen, with the title of its group.
fn plan_row(m: &AppModel, path: &str) -> Option<(String, PlanRowProps)> {
    let mut groups = m.plans_props(desktop::now()).groups.into_iter();
    groups.find_map(|g| {
        let row = g.rows.into_iter().find(|r| r.path == path)?;
        Some((g.title, row))
    })
}

fn line_of(menu: &PlanMenuProps, words: &str) -> Action {
    let line = menu.lines.iter().find(|l| l.words == words);
    line.unwrap_or_else(|| panic!("{words} in {menu:?}"))
        .action
        .clone()
}

/// The Plans screen, as a person uses it.
impl App {
    /// A press, until the core has answered and the plans are read again.
    fn press(&mut self, action: Action) {
        let id = || "id".to_owned();
        let msg = action.msg(desktop::now(), id).expect("a message");
        self.send(msg);
        self.settle("a press on Plans", |_| true);
    }

    /// The group and the sentence of a plan.
    fn stands(&self, path: &str) -> String {
        let (group, row) = plan_row(&self.model, path).expect("a row");
        let words: String = row.sentence.iter().map(|p| p.text.as_str()).collect();
        format!("{group}: {words}")
    }

    /// The line at the bottom with its button, and a cross for its close mark.
    fn told(&self) -> String {
        let Some(line) = self.model.plans_props(desktop::now()).undo else {
            return "-".into();
        };
        let button = line.button.map(|b| format!(" [{}]", b.label));
        let close = if line.close.is_some() { " x" } else { "" };
        format!("{}{}{close}", line.text, button.unwrap_or_default())
    }

    fn menu(&mut self, path: &str) -> PlanMenuProps {
        let (_, row) = plan_row(&self.model, path).expect("a row");
        self.press(row.more.expect("…").action);
        match self.model.plans_props(desktop::now()).gesture {
            Some(PlanGestureProps::Menu(menu)) => menu,
            other => panic!("a menu: {other:?}"),
        }
    }

    fn choose(&mut self, path: &str, words: &str) {
        let menu = self.menu(path);
        self.press(line_of(&menu, words));
    }

    /// Presses a plan in the open picker.
    fn pick(&mut self, name: &str) {
        let gesture = self.model.plans_props(desktop::now()).gesture;
        let Some(PlanGestureProps::Picker(picker)) = gesture else {
            panic!("a picker: {gesture:?}");
        };
        let PlanPickerBody::Plans(plans) = picker.body else {
            panic!("the list of plans");
        };
        let line = plans.lines.into_iter().find(|l| l.name == name);
        let action = line.and_then(|l| l.action);
        self.press(action.unwrap_or_else(|| panic!("{name} can be chosen")));
    }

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
    let bin =
        PathBuf::from(std::env::var_os("RONDUN_BIN").expect("RONDUN_BIN names the rondun program"));
    let bin = std::fs::canonicalize(&bin).expect("RONDUN_BIN exists");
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
    plans(&world, &mut app, &mut cx, &out);
    println!(
        "core log:\n{}",
        std::fs::read_to_string(world.dir.join("core.log")).unwrap_or_default()
    );
}
