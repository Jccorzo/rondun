//! The window's content: the shell with the screen the model chose. The app sets new props
//! after every model update; `Root` also owns the few live GPUI text input states and passes
//! them into pure `#[hot_ui]` views through `UiSlots`.

use desktop_model::plans::{PlanGestureProps, PlanPickerBody, PlanPickerProps};
use desktop_model::props::{Action, ScreenProps, ShellProps};
use desktop_model::sessions::SessionsKey;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable as _,
    InteractiveElement as _, IntoElement, KeyDownEvent, Keystroke, ParentElement as _, Render,
    Styled as _, Subscription, Window, div,
};

use crate::brand::{self, Palette};
use crate::hot_bridge::{UiCallback, UiSlots};
use crate::{
    files, first_steps, history, now, people, plans, review, settings, shell, tools, welcome, work,
};

/// Whether a menu or a dialog of the window lies over the screen: the keys are its own.
fn is_covered(shell: &ShellProps) -> bool {
    shell.team_menu_open
        || shell.add_repo.is_some()
        || shell.create_team.is_some()
        || shell.new_file.is_some()
        || shell.new_plan.is_some()
        || shell.new_project.is_some()
        || shell.move_list.is_some()
        || shell.link_picker.is_some()
}

/// The picker that is open for a plan, in the list or at the opened plan.
fn plan_picker(screen: &ScreenProps) -> Option<&PlanPickerProps> {
    let gesture = match screen {
        ScreenProps::Plans(p) => &p.gesture,
        ScreenProps::Files(p) => &p.open.as_ref()?.plans.gesture,
        _ => return None,
    };
    match gesture {
        Some(PlanGestureProps::Picker(p)) => Some(&**p),
        _ => None,
    }
}

/// The field of that picker which is drawn: its search, or what a person does.
#[derive(Clone, Copy, PartialEq)]
enum PlanPick {
    Search,
    What,
}

/// Draws one screen's view.
pub fn render_screen(
    screen: &ScreenProps,
    covered: bool,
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
        ScreenProps::Plans(p) => plans::render_plans(p, covered, pal, slots, on_action, window, cx),
        ScreenProps::Files(p) => files::render_files(p, covered, pal, slots, on_action, window, cx),
        ScreenProps::Tools(p) => tools::render_tools(p, pal, slots, on_action, window, cx),
        ScreenProps::Settings(p) => settings::render_settings(p, pal, slots, on_action, window, cx),
        ScreenProps::Review(p) => review::render_review(p, pal, slots, on_action, window, cx),
        ScreenProps::FirstSteps(p) => {
            first_steps::render_first_steps(p, pal, slots, on_action, window, cx)
        }
        ScreenProps::Work(p) => work::render_work(p, pal, slots, on_action, window, cx),
        ScreenProps::People(p) => people::render_people(p, pal, slots, on_action, window, cx),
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
    let fullscreen_file = match screen {
        ScreenProps::Files(f) => f
            .open
            .as_ref()
            .and_then(|o| files::render_fullscreen_file(o, &pal, &on_action)),
        _ => None,
    };
    if let ScreenProps::Files(f) = screen
        && let Some(o) = &f.open
        && o.tab == desktop_model::files::ProjectTab::Repositories
        && let Some(tab) = o.repo_picker
    {
        let picker = files::repo_picker(o, tab, &pal, &mut slots, &on_action);
        slots = slots.with("repo-picker", picker);
    }
    let covered = is_covered(shell_props);
    let content = render_screen(
        screen,
        covered,
        &pal,
        &mut slots,
        on_action.clone(),
        window,
        cx,
    );
    let mut shell_slots = slots.with("screen", content);
    if let Some(fs) = fullscreen_file {
        shell_slots = shell_slots.with("fullscreen-file", fs);
    }
    shell::render_shell(shell_props, &pal, &mut shell_slots, on_action, window, cx)
}

#[derive(Default)]
struct LastSynced {
    history_search: String,
    plans_search: String,
    projects_search: String,
    file_search: String,
    repo_query: String,
    github_address: String,
    add_repo_folder: String,
    create_team_name: String,
    people_email: String,
    new_file_path: String,
    new_file_content: String,
    new_plan_title: String,
    new_plan_steps: String,
    new_project_name: String,
    new_project_search: String,
    link_search: String,
    plan_pick_search: String,
    plan_pick_what: String,
    /// One for each field of `Inputs::launch_models`.
    launch_models: Vec<String>,
}

struct Inputs {
    history_search: Entity<InputState>,
    plans_search: Entity<InputState>,
    projects_search: Entity<InputState>,
    file_search: Entity<InputState>,
    repo_query: Entity<InputState>,
    github_address: Entity<InputState>,
    add_repo_folder: Entity<InputState>,
    create_team_name: Entity<InputState>,
    people_email: Entity<InputState>,
    new_file_path: Entity<InputState>,
    new_file_content: Entity<InputState>,
    new_plan_title: Entity<InputState>,
    new_plan_steps: Entity<TextareaState>,
    new_project_name: Entity<InputState>,
    new_project_search: Entity<InputState>,
    link_search: Entity<InputState>,
    plan_pick_search: Entity<InputState>,
    plan_pick_what: Entity<InputState>,
    /// The field for each provider's model: the provider's word and its field.
    launch_models: Vec<(String, Entity<InputState>)>,
    last_synced: LastSynced,
    was_new_plan_open: bool,
    was_new_project_open: bool,
    was_link_picker_open: bool,
    plan_pick: Option<PlanPick>,
    _subs: Vec<Subscription>,
}

/// The window's root view.
pub struct Root {
    shell: ShellProps,
    screen: ScreenProps,
    on_action: UiCallback<Action>,
    inputs: Option<Inputs>,
    focus: Option<FocusHandle>,
}

impl Root {
    pub fn new(shell: ShellProps, screen: ScreenProps, on_action: UiCallback<Action>) -> Root {
        Root {
            shell,
            screen,
            on_action,
            inputs: None,
            focus: None,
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

    #[cfg(feature = "test-support")]
    pub fn create_team_input(&self) -> Option<Entity<InputState>> {
        self.inputs.as_ref().map(|i| i.create_team_name.clone())
    }

    /// The field where the model of the provider with the word `tool` is typed.
    #[cfg(feature = "test-support")]
    pub fn launch_model_input(&self, tool: &str) -> Option<Entity<InputState>> {
        let inputs = self.inputs.as_ref()?;
        let (_, field) = inputs.launch_models.iter().find(|(word, _)| word == tool)?;
        Some(field.clone())
    }

    fn ensure_inputs(&mut self, window: &mut Window, cx: &mut Context<Root>) {
        if self.inputs.is_some() {
            return;
        }
        let make = |placeholder: &'static str, window: &mut Window, cx: &mut Context<Root>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        let repo_query = make("Search by name or path", window, cx);
        let github_address = make("owner/repository or GitHub URL", window, cx);
        let history_search = make("Search sessions…", window, cx);
        let plans_search = make("Search plans…", window, cx);
        let projects_search = make("Search projects…", window, cx);
        let file_search = make("Filter files…", window, cx);
        let add_repo_folder = make("Paste a folder path or browse…", window, cx);
        let create_team_name = make("e.g. Acme Engineering", window, cx);
        let people_email = make("name@example.com", window, cx);
        let new_file_path = make("notes/architecture.md", window, cx);
        let new_file_content = make("Optional first line or heading", window, cx);
        let new_plan_title = make("Plan title", window, cx);
        let new_plan_steps = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("Add steps, one per line, or paste Markdown…")
                .soft_wrap(true)
                .auto_grow(6, 12)
        });
        let new_project_name = make("e.g. Mobile App", window, cx);
        let new_project_search = make("Search repositories…", window, cx);
        let link_search = make("Search sessions…", window, cx);
        let plan_pick_search = make("", window, cx);
        let plan_pick_what = make("", window, cx);
        let launch_models: Vec<(String, Entity<InputState>)> =
            desktop_model::launch::model_fields()
                .into_iter()
                .map(|(tool, placeholder)| {
                    let field = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
                    (tool, field)
                })
                .collect();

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
                            let cb = cb.clone();
                            // Defer past the current Root subscription lease so an `on_action`
                            // handler that calls `root.update(...)` never re-enters `Root`.
                            window.defer(cx, move |window, cx| {
                                cb.emit(on_change(val), window, cx);
                            });
                        }
                        InputEvent::PressEnter { .. } => {
                            if let Some(act) = on_enter.clone() {
                                let cb = cb.clone();
                                window.defer(cx, move |window, cx| {
                                    cb.emit(act, window, cx);
                                });
                            }
                        }
                        _ => {}
                    },
                ));
            };
        bind(
            &mut subs,
            &repo_query,
            Action::SetRepoQuery,
            None,
            self.on_action.clone(),
            window,
            cx,
        );
        bind(
            &mut subs,
            &github_address,
            Action::SetGithubAddress,
            Some(Action::LinkGithub),
            self.on_action.clone(),
            window,
            cx,
        );
        bind(
            &mut subs,
            &history_search,
            Action::SetHistorySearch,
            None,
            self.on_action.clone(),
            window,
            cx,
        );
        bind(
            &mut subs,
            &plans_search,
            Action::SetPlansSearch,
            None,
            self.on_action.clone(),
            window,
            cx,
        );
        bind(
            &mut subs,
            &projects_search,
            Action::SetProjectsSearch,
            None,
            self.on_action.clone(),
            window,
            cx,
        );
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
            &create_team_name,
            Action::SetCreateTeamName,
            Some(Action::CreateTeam),
            self.on_action.clone(),
            window,
            cx,
        );
        bind(
            &mut subs,
            &people_email,
            Action::SetPeopleEmail,
            Some(Action::InviteByEmail),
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
        // Title Enter moves focus into the multi-line plan body instead of launching prematurely.
        {
            let cb = self.on_action.clone();
            let steps_for_focus = new_plan_steps.clone();
            subs.push(cx.subscribe_in(
                &new_plan_title,
                window,
                move |_root, state, event, window, cx| match event {
                    InputEvent::Change => {
                        let val = state.read(cx).value().to_string();
                        let cb = cb.clone();
                        window.defer(cx, move |window, cx| {
                            cb.emit(Action::SetNewPlanTitle(val), window, cx);
                        });
                    }
                    InputEvent::PressEnter { .. } => {
                        let steps = steps_for_focus.clone();
                        window.defer(cx, move |window, cx| {
                            steps.update(cx, |s, cx| s.focus(window, cx));
                        });
                    }
                    _ => {}
                },
            ));
        }
        {
            let cb = self.on_action.clone();
            subs.push(cx.subscribe_in(
                &new_plan_steps,
                window,
                move |_root, state, event, window, cx| {
                    if matches!(event, InputEvent::Change) {
                        let val = state.read(cx).value().to_string();
                        let cb = cb.clone();
                        window.defer(cx, move |window, cx| {
                            cb.emit(Action::SetNewPlanSteps(val), window, cx);
                        });
                    }
                },
            ));
        }

        bind(
            &mut subs,
            &new_project_name,
            Action::SetNewProjectName,
            Some(Action::SubmitNewProject),
            self.on_action.clone(),
            window,
            cx,
        );
        bind(
            &mut subs,
            &new_project_search,
            Action::SetNewProjectQuery,
            None,
            self.on_action.clone(),
            window,
            cx,
        );
        bind(
            &mut subs,
            &link_search,
            Action::SetLinkSearch,
            None,
            self.on_action.clone(),
            window,
            cx,
        );
        bind(
            &mut subs,
            &plan_pick_search,
            Action::SetPlanPickSearch,
            None,
            self.on_action.clone(),
            window,
            cx,
        );
        bind(
            &mut subs,
            &plan_pick_what,
            Action::SetPlanPickWhat,
            None,
            self.on_action.clone(),
            window,
            cx,
        );

        for (tool, field) in &launch_models {
            let cb = self.on_action.clone();
            let tool = tool.clone();
            subs.push(
                cx.subscribe_in(field, window, move |_root, state, event, window, cx| {
                    if matches!(event, InputEvent::Change) {
                        let text = state.read(cx).value().to_string();
                        let (cb, tool) = (cb.clone(), tool.clone());
                        window.defer(cx, move |window, cx| {
                            cb.emit(Action::TypeLaunchModel { tool, text }, window, cx);
                        });
                    }
                }),
            );
        }

        self.inputs = Some(Inputs {
            history_search,
            plans_search,
            projects_search,
            file_search,
            repo_query,
            github_address,
            add_repo_folder,
            create_team_name,
            people_email,
            new_file_path,
            new_file_content,
            new_plan_title,
            new_plan_steps,
            new_project_name,
            new_project_search,
            link_search,
            plan_pick_search,
            plan_pick_what,
            last_synced: LastSynced {
                launch_models: vec![String::new(); launch_models.len()],
                ..LastSynced::default()
            },
            launch_models,
            was_new_plan_open: false,
            was_new_project_open: false,
            was_link_picker_open: false,
            plan_pick: None,
            _subs: subs,
        });
    }

    fn sync_inputs(&mut self, window: &mut Window, cx: &mut Context<Root>) {
        let Some(inputs) = &mut self.inputs else {
            return;
        };
        let sync = |entity: &Entity<InputState>,
                    last: &mut String,
                    want: &str,
                    window: &mut Window,
                    cx: &mut Context<Root>| {
            if last.as_str() != want {
                *last = want.to_owned();
                if entity.read(cx).value().as_str() != want {
                    let text = want.to_owned();
                    entity.update(cx, |s, cx| s.set_value(text, window, cx));
                }
            }
        };
        let repo_want = match &self.screen {
            ScreenProps::Files(f) => f.open.as_ref().map_or("", |o| o.repo_query.as_str()),
            _ => "",
        };
        sync(
            &inputs.repo_query,
            &mut inputs.last_synced.repo_query,
            repo_want,
            window,
            cx,
        );
        let github_want = match &self.screen {
            ScreenProps::Files(f) => f.open.as_ref().map_or("", |o| o.github_address.as_str()),
            _ => "",
        };
        sync(
            &inputs.github_address,
            &mut inputs.last_synced.github_address,
            github_want,
            window,
            cx,
        );
        let history_want = match &self.screen {
            ScreenProps::History(h) => h.search.as_str(),
            _ => "",
        };
        sync(
            &inputs.history_search,
            &mut inputs.last_synced.history_search,
            history_want,
            window,
            cx,
        );
        let plans_want = match &self.screen {
            ScreenProps::Plans(h) => h.search.as_str(),
            _ => "",
        };
        sync(
            &inputs.plans_search,
            &mut inputs.last_synced.plans_search,
            plans_want,
            window,
            cx,
        );
        let projects_want = match &self.screen {
            ScreenProps::Files(h) => h.search.as_str(),
            _ => "",
        };
        sync(
            &inputs.projects_search,
            &mut inputs.last_synced.projects_search,
            projects_want,
            window,
            cx,
        );
        let search_want = match &self.screen {
            ScreenProps::Files(f) => f.open.as_ref().map_or("", |o| o.search.as_str()),
            _ => "",
        };
        sync(
            &inputs.file_search,
            &mut inputs.last_synced.file_search,
            search_want,
            window,
            cx,
        );
        let add_repo = self.shell.add_repo.as_ref();
        sync(
            &inputs.add_repo_folder,
            &mut inputs.last_synced.add_repo_folder,
            add_repo.map_or("", |m| m.folder.as_str()),
            window,
            cx,
        );
        sync(
            &inputs.create_team_name,
            &mut inputs.last_synced.create_team_name,
            self.shell
                .create_team
                .as_ref()
                .map_or("", |m| m.name.as_str()),
            window,
            cx,
        );
        let people_email = match &self.screen {
            ScreenProps::People(p) => p.by_email.as_ref().map_or("", |f| f.email.as_str()),
            _ => "",
        };
        sync(
            &inputs.people_email,
            &mut inputs.last_synced.people_email,
            people_email,
            window,
            cx,
        );
        sync(
            &inputs.new_file_path,
            &mut inputs.last_synced.new_file_path,
            self.shell.new_file.as_ref().map_or("", |m| m.path.as_str()),
            window,
            cx,
        );
        sync(
            &inputs.new_file_content,
            &mut inputs.last_synced.new_file_content,
            self.shell
                .new_file
                .as_ref()
                .map_or("", |m| m.content.as_str()),
            window,
            cx,
        );
        sync(
            &inputs.new_plan_title,
            &mut inputs.last_synced.new_plan_title,
            self.shell
                .new_plan
                .as_ref()
                .map_or("", |m| m.title.as_str()),
            window,
            cx,
        );
        let steps_want = self
            .shell
            .new_plan
            .as_ref()
            .map_or("", |m| m.steps.as_str());
        if inputs.last_synced.new_plan_steps.as_str() != steps_want {
            inputs.last_synced.new_plan_steps = steps_want.to_owned();
            if inputs.new_plan_steps.read(cx).value().as_str() != steps_want {
                let text = steps_want.to_owned();
                inputs
                    .new_plan_steps
                    .update(cx, |s, cx| s.set_value(text, window, cx));
            }
        }
        let is_new_plan_open = self.shell.new_plan.is_some();
        if is_new_plan_open && !inputs.was_new_plan_open {
            let title = inputs.new_plan_title.clone();
            window.defer(cx, move |window, cx| {
                title.update(cx, |s, cx| s.focus(window, cx));
            });
        }
        inputs.was_new_plan_open = is_new_plan_open;
        sync(
            &inputs.new_project_name,
            &mut inputs.last_synced.new_project_name,
            self.shell
                .new_project
                .as_ref()
                .map_or("", |m| m.name.as_str()),
            window,
            cx,
        );
        sync(
            &inputs.new_project_search,
            &mut inputs.last_synced.new_project_search,
            self.shell
                .new_project
                .as_ref()
                .map_or("", |m| m.query.as_str()),
            window,
            cx,
        );
        let is_new_project_open = self.shell.new_project.is_some();
        if is_new_project_open && !inputs.was_new_project_open {
            let name = inputs.new_project_name.clone();
            window.defer(cx, move |window, cx| {
                name.update(cx, |s, cx| s.focus(window, cx));
            });
        }
        inputs.was_new_project_open = is_new_project_open;
        sync(
            &inputs.link_search,
            &mut inputs.last_synced.link_search,
            self.shell
                .link_picker
                .as_ref()
                .map_or("", |p| p.search.as_str()),
            window,
            cx,
        );
        let picker = plan_picker(&self.screen).map(|p| &p.body);
        let (search, what) = match picker {
            Some(PlanPickerBody::Plans(b)) => (b.search.as_str(), ""),
            Some(PlanPickerBody::Person(b)) => ("", b.what.as_str()),
            None => ("", ""),
        };
        sync(
            &inputs.plan_pick_search,
            &mut inputs.last_synced.plan_pick_search,
            search,
            window,
            cx,
        );
        sync(
            &inputs.plan_pick_what,
            &mut inputs.last_synced.plan_pick_what,
            what,
            window,
            cx,
        );
        let pick = picker.map(|body| match body {
            PlanPickerBody::Plans(_) => PlanPick::Search,
            PlanPickerBody::Person(_) => PlanPick::What,
        });
        if inputs.plan_pick != pick {
            inputs.plan_pick = pick;
            if let Some(PlanPickerBody::Plans(b)) = picker {
                let hint = b.search_hint.clone();
                inputs
                    .plan_pick_search
                    .update(cx, |s, cx| s.set_placeholder(hint, window, cx));
            }
            // The picker opens at its field. Closed, the focus goes back to the plan.
            let field = pick.map(|pick| match pick {
                PlanPick::Search => inputs.plan_pick_search.clone(),
                PlanPick::What => inputs.plan_pick_what.clone(),
            });
            if let Some(field) = field {
                window.defer(cx, move |window, cx| {
                    field.update(cx, |s, cx| s.focus(window, cx));
                });
            }
        }
        // A model's field follows the model only where its provider's picks are in view.
        for (i, (tool, field)) in inputs.launch_models.iter().enumerate() {
            if let Some(want) = launch_model_text(&self.shell, &self.screen, tool) {
                sync(
                    field,
                    &mut inputs.last_synced.launch_models[i],
                    want,
                    window,
                    cx,
                );
            }
        }
    }
}

/// What `tool`'s model field holds, where the provider's picks are shown: the New plan
/// dialog, the Continue panel, or the open plan's Start.
fn launch_model_text<'a>(
    shell: &'a ShellProps,
    screen: &'a ScreenProps,
    tool: &str,
) -> Option<&'a str> {
    let in_dialog = shell.new_plan.as_ref().and_then(|m| m.options.as_ref());
    let on_screen = match screen {
        ScreenProps::Work(w) => w.cont.options.as_ref(),
        ScreenProps::Files(f) => f
            .open
            .as_ref()
            .and_then(|o| o.start_options.iter().find(|opt| opt.tool == tool)),
        _ => None,
    };
    [in_dialog, on_screen]
        .into_iter()
        .flatten()
        .find(|o| o.tool == tool)
        .map(|o| o.model_field.text.as_str())
}

fn command_key(k: &Keystroke, key: &str) -> bool {
    let m = &k.modifiers;
    let command = if cfg!(target_os = "macos") {
        m.platform && !m.control
    } else {
        m.control && !m.platform
    };
    k.key == key && command && !m.alt && !m.shift && !m.function
}

/// The key of the Sessions screen a keystroke is, if any: 1 to 9 and the arrows without a
/// modifier, Enter, and Cmd+Z (Ctrl+Z off macOS) for Undo.
pub fn sessions_key(k: &Keystroke) -> Option<SessionsKey> {
    let m = &k.modifiers;
    if command_key(k, "z") {
        return Some(SessionsKey::Undo);
    }
    if m.platform || m.control || m.alt || m.function {
        return None;
    }
    match k.key.as_str() {
        "up" => Some(SessionsKey::Up),
        "down" => Some(SessionsKey::Down),
        "enter" => Some(SessionsKey::Enter),
        d if d.len() == 1 && ("1"..="9").contains(&d) => {
            d.parse::<u8>().ok().map(SessionsKey::Number)
        }
        _ => None,
    }
}

impl Render for Root {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Root>) -> impl IntoElement {
        self.ensure_inputs(window, cx);
        self.sync_inputs(window, cx);
        let focus = self.focus.get_or_insert_with(|| cx.focus_handle()).clone();
        let link_picker = self.shell.link_picker.as_ref();
        if let Some(inputs) = &mut self.inputs
            && inputs.was_link_picker_open != link_picker.is_some()
        {
            inputs.was_link_picker_open = link_picker.is_some();
            // The picker opens at its search. Closed, the field is drawn nowhere and would keep
            // every key: the window's own handle takes the focus again.
            let to = match link_picker {
                Some(_) => inputs.link_search.read(cx).focus_handle(cx),
                None => focus.clone(),
            };
            window.defer(cx, move |window, cx| to.focus(window, cx));
        }
        let mut slots = UiSlots::new();
        if let Some(inputs) = &self.inputs {
            slots = slots
                .with(
                    "repo-query",
                    Input::new(&inputs.repo_query)
                        .cleanable(true)
                        .w_full()
                        .into_any_element(),
                )
                .with(
                    "github-address",
                    Input::new(&inputs.github_address)
                        .small()
                        .cleanable(true)
                        .w_full()
                        .into_any_element(),
                )
                .with(
                    "history-search",
                    Input::new(&inputs.history_search)
                        .h(gpui_kit::px(30.))
                        .cleanable(true)
                        .w_full()
                        .into_any_element(),
                )
                .with(
                    "plans-search",
                    Input::new(&inputs.plans_search)
                        .h(gpui_kit::px(30.))
                        .cleanable(true)
                        .w_full()
                        .into_any_element(),
                )
                .with(
                    "projects-search",
                    Input::new(&inputs.projects_search)
                        .h(gpui_kit::px(30.))
                        .cleanable(true)
                        .w_full()
                        .into_any_element(),
                )
                .with(
                    "file-search",
                    Input::new(&inputs.file_search)
                        .small()
                        .cleanable(true)
                        .w_full()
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
                    "create-team-name",
                    Input::new(&inputs.create_team_name)
                        .small()
                        .w_full()
                        .into_any_element(),
                )
                .with(
                    "people-email",
                    Input::new(&inputs.people_email)
                        .h(gpui_kit::px(32.))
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
                )
                .with(
                    "new-plan-title",
                    Input::new(&inputs.new_plan_title)
                        .appearance(false)
                        .large()
                        .w_full()
                        .into_any_element(),
                )
                .with(
                    "new-plan-steps",
                    Textarea::new(&inputs.new_plan_steps)
                        .appearance(false)
                        .w_full()
                        .into_any_element(),
                )
                .with(
                    "new-project-name",
                    Input::new(&inputs.new_project_name)
                        .appearance(false)
                        .w_full()
                        .into_any_element(),
                )
                .with(
                    "new-project-search",
                    Input::new(&inputs.new_project_search)
                        .appearance(false)
                        .small()
                        .w_full()
                        .into_any_element(),
                )
                .with(
                    "link-search",
                    Input::new(&inputs.link_search)
                        .h(gpui_kit::px(30.))
                        .cleanable(true)
                        .w_full()
                        .into_any_element(),
                );
        }
        if let Some(inputs) = &self.inputs
            && let Some(picker) = plan_picker(&self.screen)
        {
            slots = match &picker.body {
                PlanPickerBody::Plans(_) => slots.with(
                    "plan-pick-search",
                    Input::new(&inputs.plan_pick_search)
                        .min_h(gpui_kit::px(30.))
                        .cleanable(true)
                        .w_full()
                        .into_any_element(),
                ),
                PlanPickerBody::Person(b) => slots.with(
                    "plan-pick-what",
                    Input::new(&inputs.plan_pick_what)
                        .aria_label(b.what_label.clone())
                        .min_h(gpui_kit::px(30.))
                        .w_full()
                        .into_any_element(),
                ),
            };
        }
        if let Some(inputs) = &self.inputs {
            // The New plan dialog draws the field while it is open; the screen under it
            // shows the text and can't change it.
            let place = if self.shell.new_plan.is_some() {
                "new-plan-model"
            } else {
                "launch-model"
            };
            for (tool, field) in &inputs.launch_models {
                slots = slots.with(
                    format!("{place}-{tool}"),
                    Input::new(field).small().w_full().into_any_element(),
                );
            }
        }
        let key_cb = self.on_action.clone();
        let new_plan_can_submit = self.shell.new_plan.as_ref().is_some_and(|m| m.can_submit);
        let new_project_can_submit = self
            .shell
            .new_project
            .as_ref()
            .is_some_and(|m| m.can_submit);
        // The keys of Sessions go nowhere else: a text field that has the focus keeps its own
        // keys (the model checks `typing`, and that no dialog is open).
        let on_sessions = matches!(self.screen, ScreenProps::Now(_));
        // Plans and Projects draw the undo line too: Cmd+Z works there.
        let can_undo = matches!(self.screen, ScreenProps::Plans(_) | ScreenProps::Files(_));
        let shell = &self.shell;
        let search = self.inputs.as_ref().and_then(|i| match &self.screen {
            _ if shell.link_picker.is_some() => {
                Some((i.link_search.clone(), Action::SetLinkSearch(String::new())))
            }
            _ if is_covered(shell) => None,
            screen if plan_picker(screen).is_some() => match i.plan_pick {
                Some(PlanPick::Search) => Some((
                    i.plan_pick_search.clone(),
                    Action::SetPlanPickSearch(String::new()),
                )),
                _ => None,
            },
            ScreenProps::Plans(p) if !p.groups.is_empty() || !p.search.is_empty() => Some((
                i.plans_search.clone(),
                Action::SetPlansSearch(String::new()),
            )),
            ScreenProps::Files(p)
                if p.open.is_none() && (!p.projects.is_empty() || !p.search.is_empty()) =>
            {
                Some((
                    i.projects_search.clone(),
                    Action::SetProjectsSearch(String::new()),
                ))
            }
            _ => None,
        });
        let clear_cb = key_cb.clone();
        let text_fields: Vec<FocusHandle> = self.inputs.as_ref().map_or(Vec::new(), |i| {
            let mut fields = vec![
                i.history_search.read(cx).focus_handle(cx),
                i.plans_search.read(cx).focus_handle(cx),
                i.projects_search.read(cx).focus_handle(cx),
                i.file_search.read(cx).focus_handle(cx),
                i.repo_query.read(cx).focus_handle(cx),
                i.github_address.read(cx).focus_handle(cx),
                i.add_repo_folder.read(cx).focus_handle(cx),
                i.create_team_name.read(cx).focus_handle(cx),
                i.people_email.read(cx).focus_handle(cx),
                i.new_file_path.read(cx).focus_handle(cx),
                i.new_file_content.read(cx).focus_handle(cx),
                i.new_plan_title.read(cx).focus_handle(cx),
                i.new_plan_steps.read(cx).focus_handle(cx),
                i.new_project_name.read(cx).focus_handle(cx),
                i.new_project_search.read(cx).focus_handle(cx),
                i.link_search.read(cx).focus_handle(cx),
                i.plan_pick_search.read(cx).focus_handle(cx),
                i.plan_pick_what.read(cx).focus_handle(cx),
            ];
            fields.extend(
                i.launch_models
                    .iter()
                    .map(|(_, field)| field.read(cx).focus_handle(cx)),
            );
            fields
        });
        // The picker's own keys: whether [Link sessions] is on, and where Enter means it. On a
        // button of the picker, Enter is that button's.
        let picker_can_send = shell.link_picker.as_ref().map(|p| p.can_send);
        let picker_focus = self
            .inputs
            .as_ref()
            .map(|i| i.link_search.read(cx).focus_handle(cx));
        let own_focus = focus.clone();
        // Nothing has the focus at first: the window's own handle takes it, so keys arrive.
        if window.focused(cx).is_none() {
            focus.focus(window, cx);
        }
        div()
            .size_full()
            .track_focus(&focus)
            .capture_key_down(move |ev: &KeyDownEvent, window, cx| {
                let Some((field, clear)) = &search else {
                    return;
                };
                if command_key(&ev.keystroke, "f") {
                    field.update(cx, |s, cx| {
                        s.focus(window, cx);
                        s.select_all(window, cx);
                    });
                    cx.stop_propagation();
                } else if ev.keystroke.key == "escape"
                    && field.read(cx).focus_handle(cx).is_focused(window)
                    && !field.read(cx).value().is_empty()
                {
                    clear_cb.emit(clear.clone(), window, cx);
                    cx.stop_propagation();
                }
            })
            .on_key_down(move |ev: &KeyDownEvent, window, cx| {
                let key = ev.keystroke.key.as_str();
                if key == "escape" {
                    key_cb.emit(Action::DismissOverlay, window, cx);
                } else if let Some(can_send) = picker_can_send
                    && matches!(key, "up" | "down" | "enter")
                {
                    let in_list = own_focus.is_focused(window)
                        || picker_focus.as_ref().is_some_and(|f| f.is_focused(window));
                    if key != "enter" {
                        let down = key == "down";
                        key_cb.emit(Action::StepLink { down }, window, cx);
                    } else if can_send && in_list {
                        key_cb.emit(Action::SendLink, window, cx);
                    }
                } else if let Some(key) = sessions_key(&ev.keystroke)
                    && (on_sessions || (can_undo && key == SessionsKey::Undo))
                {
                    let typing = text_fields.iter().any(|h| h.contains_focused(window, cx));
                    key_cb.emit(Action::SessionsKey { key, typing }, window, cx);
                } else if new_plan_can_submit
                    && ev.keystroke.key == "enter"
                    && (ev.keystroke.modifiers.platform || ev.keystroke.modifiers.control)
                {
                    key_cb.emit(Action::CreateNewPlan(true), window, cx);
                } else if new_project_can_submit
                    && ev.keystroke.key == "enter"
                    && (ev.keystroke.modifiers.platform || ev.keystroke.modifiers.control)
                {
                    key_cb.emit(Action::SubmitNewProject, window, cx);
                }
            })
            .child(render_window(
                &self.shell,
                &self.screen,
                slots,
                self.on_action.clone(),
                window,
                cx,
            ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_keys_of_sessions() {
        fn k(s: &'static str) -> Option<SessionsKey> {
            sessions_key(&Keystroke::parse(s).expect("a keystroke"))
        }
        assert_eq!(k("1"), Some(SessionsKey::Number(1)));
        assert_eq!(k("9"), Some(SessionsKey::Number(9)));
        assert_eq!(k("0"), None);
        assert_eq!(k("a"), None);
        assert_eq!(k("up"), Some(SessionsKey::Up));
        assert_eq!(k("down"), Some(SessionsKey::Down));
        assert_eq!(k("enter"), Some(SessionsKey::Enter));
        let (undo, other) = if cfg!(target_os = "macos") {
            ("cmd-z", "ctrl-z")
        } else {
            ("ctrl-z", "cmd-z")
        };
        assert_eq!(k(undo), Some(SessionsKey::Undo));
        assert_eq!(k(other), None);
        assert_eq!(k("z"), None);
        assert_eq!(k("ctrl-1"), None);
        assert_eq!(k("cmd-enter"), None);
    }
}
