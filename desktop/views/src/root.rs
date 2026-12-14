//! The window's content: the shell with the screen the model chose. The app sets new props
//! after every model update; `Root` also owns the few live GPUI text input states and passes
//! them into pure `#[hot_ui]` views through `UiSlots`.

use desktop_model::props::{Action, ScreenProps, ShellProps};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, IntoElement, Render, Styled as _,
    Subscription, Window, px,
};

use crate::brand::{self, Palette};
use crate::hot_bridge::{UiCallback, UiSlots};
use crate::{files, first_steps, history, now, review, settings, shell, tools, welcome, work};

/// Draws one screen's view.
pub fn render_screen(
    screen: &ScreenProps,
    pal: &Palette,
    slots: &mut UiSlots,
    on_action: UiCallback<Action>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    match screen {
        ScreenProps::Welcome(p) => welcome::render_welcome(p, pal, slots, on_action, window, cx),
        ScreenProps::Now(p) => now::render_now(p, pal, slots, on_action, window, cx),
        ScreenProps::History(p) => history::render_history(p, pal, slots, on_action, window, cx),
        ScreenProps::Files(p) => files::render_files(p, pal, slots, on_action, window, cx),
        ScreenProps::Tools(p) => tools::render_tools(p, pal, slots, on_action, window, cx),
        ScreenProps::Settings(p) => settings::render_settings(p, pal, slots, on_action, window, cx),
        ScreenProps::Review(p) => review::render_review(p, pal, slots, on_action, window, cx),
        ScreenProps::FirstSteps(p) => {
            first_steps::render_first_steps(p, pal, slots, on_action, window, cx)
        }
        ScreenProps::Work(p) => work::render_work(p, pal, slots, on_action, window, cx),
    }
}

/// Draws the shell around a screen.
pub fn render_window(
    shell_props: &ShellProps,
    screen: &ScreenProps,
    mut slots: UiSlots,
    on_action: UiCallback<Action>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let pal = brand::palette(cx);
    let content = render_screen(screen, &pal, &mut slots, on_action.clone(), window, cx);
    let mut shell_slots = slots.with("screen", content);
    shell::render_shell(shell_props, &pal, &mut shell_slots, on_action, window, cx)
}

struct Inputs {
    file_search: Entity<InputState>,
    add_repo_folder: Entity<InputState>,
    add_repo_project: Entity<InputState>,
    create_team_name: Entity<InputState>,
    new_file_path: Entity<InputState>,
    new_file_content: Entity<InputState>,
    _subs: Vec<Subscription>,
}

/// The window's root view.
pub struct Root {
    shell: ShellProps,
    screen: ScreenProps,
    on_action: UiCallback<Action>,
    inputs: Option<Inputs>,
}

impl Root {
    pub fn new(shell: ShellProps, screen: ScreenProps, on_action: UiCallback<Action>) -> Root {
        Root {
            shell,
            screen,
            on_action,
            inputs: None,
        }
    }

    /// New props from the model; redraws only when something changed.
    pub fn set(&mut self, shell: ShellProps, screen: ScreenProps, cx: &mut Context<Root>) {
        if shell != self.shell || screen != self.screen {
            self.shell = shell;
            self.screen = screen;
            cx.notify();
        }
    }

    pub fn screen(&self) -> &ScreenProps {
        &self.screen
    }

    fn ensure_inputs(&mut self, window: &mut Window, cx: &mut Context<Root>) {
        if self.inputs.is_some() {
            return;
        }
        let make = |placeholder: &'static str, window: &mut Window, cx: &mut Context<Root>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        let file_search = make("Filter files…", window, cx);
        let add_repo_folder = make("/Users/you/Code/my-repo or any folder", window, cx);
        let add_repo_project = make("New project name (e.g. shop)", window, cx);
        let create_team_name = make("e.g. Acme Engineering", window, cx);
        let new_file_path = make("notes/architecture.md", window, cx);
        let new_file_content = make("Optional first line or heading", window, cx);

        let mut subs = Vec::new();
        let bind =
            |subs: &mut Vec<Subscription>,
             entity: &Entity<InputState>,
             on_change: fn(String) -> Action,
             on_enter: Option<Action>,
             cb: UiCallback<Action>,
             window: &mut Window,
             cx: &mut Context<Root>| {
                subs.push(cx.subscribe_in(
                    entity,
                    window,
                    move |_root, state, event, window, cx| match event {
                        InputEvent::Change => {
                            let val = state.read(cx).value().to_string();
                            cb.emit(on_change(val), window, cx);
                        }
                        InputEvent::PressEnter { .. } => {
                            if let Some(act) = on_enter.clone() {
                                cb.emit(act, window, cx);
                            }
                        }
                        _ => {}
                    },
                ));
            };
        bind(
            &mut subs,
            &file_search,
            Action::SetFileSearch,
            None,
            self.on_action.clone(),
            window,
            cx,
        );
        bind(
            &mut subs,
            &add_repo_folder,
            Action::SetAddRepoFolder,
            Some(Action::SubmitAddRepo),
            self.on_action.clone(),
            window,
            cx,
        );
        bind(
            &mut subs,
            &add_repo_project,
            Action::SetAddRepoProjectName,
            Some(Action::SubmitAddRepo),
            self.on_action.clone(),
            window,
            cx,
        );
        bind(
            &mut subs,
            &create_team_name,
            Action::SetCreateTeamName,
            Some(Action::CreateTeam),
            self.on_action.clone(),
            window,
            cx,
        );
        bind(
            &mut subs,
            &new_file_path,
            Action::SetNewFilePath,
            Some(Action::CreateNewFile),
            self.on_action.clone(),
            window,
            cx,
        );
        bind(
            &mut subs,
            &new_file_content,
            Action::SetNewFileContent,
            Some(Action::CreateNewFile),
            self.on_action.clone(),
            window,
            cx,
        );

        self.inputs = Some(Inputs {
            file_search,
            add_repo_folder,
            add_repo_project,
            create_team_name,
            new_file_path,
            new_file_content,
            _subs: subs,
        });
    }

    fn sync_inputs(&self, window: &mut Window, cx: &mut Context<Root>) {
        let Some(inputs) = &self.inputs else { return };
        let sync = |entity: &Entity<InputState>,
                    want: &str,
                    window: &mut Window,
                    cx: &mut Context<Root>| {
            if entity.read(cx).value().as_str() != want {
                let text = want.to_owned();
                entity.update(cx, |s, cx| s.set_value(text, window, cx));
            }
        };
        if let ScreenProps::Files(f) = &self.screen
            && let Some(o) = &f.open
        {
            sync(&inputs.file_search, &o.search, window, cx);
        }
        let add_repo =
            self.shell
                .add_repo
                .as_ref()
                .or(if let ScreenProps::Welcome(w) = &self.screen {
                    Some(&w.add_repo)
                } else {
                    None
                });
        if let Some(m) = add_repo {
            sync(&inputs.add_repo_folder, &m.folder, window, cx);
            sync(&inputs.add_repo_project, &m.project_name, window, cx);
        }
        if let Some(m) = &self.shell.create_team {
            sync(&inputs.create_team_name, &m.name, window, cx);
        }
        if let Some(m) = &self.shell.new_file {
            sync(&inputs.new_file_path, &m.path, window, cx);
            sync(&inputs.new_file_content, &m.content, window, cx);
        }
    }
}

impl Render for Root {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Root>) -> impl IntoElement {
        self.ensure_inputs(window, cx);
        self.sync_inputs(window, cx);
        let mut slots = UiSlots::new();
        if let Some(inputs) = &self.inputs {
            slots = slots
                .with(
                    "file-search",
                    Input::new(&inputs.file_search)
                        .small()
                        .cleanable(true)
                        .w(px(176.))
                        .into_any_element(),
                )
                .with(
                    "add-repo-folder",
                    Input::new(&inputs.add_repo_folder)
                        .small()
                        .w_full()
                        .into_any_element(),
                )
                .with(
                    "add-repo-project",
                    Input::new(&inputs.add_repo_project)
                        .small()
                        .w_full()
                        .into_any_element(),
                )
                .with(
                    "create-team-name",
                    Input::new(&inputs.create_team_name)
                        .small()
                        .w_full()
                        .into_any_element(),
                )
                .with(
                    "new-file-path",
                    Input::new(&inputs.new_file_path)
                        .small()
                        .w_full()
                        .into_any_element(),
                )
                .with(
                    "new-file-content",
                    Input::new(&inputs.new_file_content)
                        .small()
                        .w_full()
                        .into_any_element(),
                );
        }
        render_window(
            &self.shell,
            &self.screen,
            slots,
            self.on_action.clone(),
            window,
            cx,
        )
    }
}
