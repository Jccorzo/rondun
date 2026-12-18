//! The window frame: left workspace sidebar (team switcher, 4 sections, clean projects list,
//! Add repo action), connection banner, active screen, overlay modals, and calm bottom status
//! bar with clickable provider icons. During onboarding, the sidebar hides so the 4-step flow has
//! full focus.

use desktop_model::app::Section;
use desktop_model::moves::{ChoiceProps, MoveListProps, MoveRepoProps};
use desktop_model::props::{
    Action, AddRepoModalProps, CreateTeamModalProps, InviteMenuProps, NewFileModalProps,
    NewPlanModalProps, NewProjectModalProps, ShellProps,
};
use desktop_model::sessions::AgentsNowProps;
use desktop_model::style::Tone;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::component::{Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, FontWeight, IntoElement, ParentElement as _, Pixels, Role, SharedString,
    Styled as _, TestSupportExt as _, Window, div, prelude::*, px,
};

use crate::brand::{self, Palette, color as c};
use crate::hot_bridge::{UiCallback, UiSlots};
use crate::parts;
use crate::widgets::{Logo, ProjectBadge, ProviderIcon, UiIcon};

/// Reusable folder-input fallback when a live GPUI input slot is not supplied (e.g. headless
/// preview renders).
fn input_box(
    slot: Option<AnyElement>,
    value: &str,
    placeholder: &str,
    pal: &Palette,
) -> AnyElement {
    if let Some(el) = slot {
        return el;
    }
    let shown = if value.is_empty() { placeholder } else { value };
    div()
        .w_full()
        .h(px(30.))
        .px_2()
        .flex()
        .items_center()
        .rounded(brand::RADIUS_CONTROL)
        .border_1()
        .border_color(c(pal.line_strong))
        .bg(c(pal.ground))
        .text_size(brand::TEXT_12)
        .text_color(c(if value.is_empty() { pal.ink_3 } else { pal.ink }))
        .truncate()
        .child(shown.to_owned())
        .into_any_element()
}

/// Shared Add Repo form body — used both in the global Add Repo modal and Onboarding Step 3.
pub fn add_repo_body(
    m: &AddRepoModalProps,
    pal: &Palette,
    slots: &mut UiSlots,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let folder_input = input_box(
        slots.try_take("add-repo-folder"),
        &m.folder,
        "/Users/you/Code/my-repo or any folder",
        pal,
    );
    let project_input = input_box(
        slots.try_take("add-repo-project"),
        &m.project_name,
        "New project name (e.g. shop)",
        pal,
    );
    let team_label = m
        .selected_team
        .as_deref()
        .and_then(|id| m.teams.iter().find(|t| t.id == id))
        .map_or("Local only", |t| t.name.as_str());
    let project_label = m
        .selected_project
        .as_deref()
        .and_then(|id| m.projects.iter().find(|p| p.id == id))
        .map(|p| p.name.as_str())
        .or_else(|| (!m.project_name.trim().is_empty()).then_some(m.project_name.trim()))
        .unwrap_or("project");
    let folder_short = m
        .folder
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("folder");

    v_flex()
        .w_full()
        .gap_3()
        .when(m.scanning, |el| {
            el.child(parts::quiet("Scanning common code folders…", pal))
        })
        .when(!m.scanned.is_empty(), |el| {
            el.child(
                v_flex()
                    .gap_1()
                    .child(parts::heading("Detected on this computer", pal))
                    .child(
                        div()
                            .id("scanned-folders")
                            .max_h(px(172.))
                            .overflow_y_scroll()
                            .rounded(brand::RADIUS_CONTROL)
                            .border_1()
                            .border_color(c(pal.line))
                            .child(v_flex().children(m.scanned.iter().enumerate().map(|(i, f)| {
                                let cb = on_action.clone();
                                let folder = f.folder.clone();
                                h_flex()
                                    .id(("scanned-folder", i))
                                    .px_3()
                                    .py(px(6.))
                                    .gap_2()
                                    .items_center()
                                    .cursor_pointer()
                                    .when(i > 0, |r| r.border_t_1().border_color(c(pal.line)))
                                    .when(f.selected, |r| r.bg(c(pal.surface_2)))
                                    .hover(|s| s.bg(c(pal.surface)))
                                    .on_click(move |_, window, cx| {
                                        cb.emit(Action::SetAddRepoFolder(folder.clone()), window, cx)
                                    })
                                    .child(UiIcon::muted(
                                        if f.is_git { "repo" } else { "folder" },
                                        13.,
                                    ))
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .child(
                                                div()
                                                    .text_size(brand::TEXT_12)
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(c(pal.ink))
                                                    .truncate()
                                                    .child(f.name.clone()),
                                            )
                                            .child(parts::mono(f.folder.clone(), pal).truncate()),
                                    )
                                    .when(f.already_tracked, |r| {
                                        r.child(
                                            div()
                                                .px(px(6.))
                                                .py(px(1.))
                                                .rounded(brand::RADIUS_CONTROL)
                                                .bg(c(pal.surface_2))
                                                .text_size(px(11.))
                                                .text_color(c(pal.ink_2))
                                                .child("Tracked"),
                                        )
                                    })
                            }))),
                    ),
            )
        })
        .child(
            v_flex()
                .gap_1()
                .child(parts::heading("Folder or git repository", pal))
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(div().flex_1().min_w_0().child(folder_input))
                        .child(parts::plain(
                            "pick-folder",
                            "Browse…",
                            Action::PickFolder,
                            on_action,
                        )),
                )
                .when(m.is_plain_folder, |el| {
                    el.child(parts::quiet(
                        "Plain folder (not a git repo): tracked directly so plans, notes, and hooks work without git.",
                        pal,
                    ))
                }),
        )
        .when_some(m.locked_project_name.clone(), |el, pname| {
            el.child(
                h_flex()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .items_center()
                    .rounded(brand::RADIUS_CONTROL)
                    .bg(c(pal.surface))
                    .child(UiIcon::new("project", 14.))
                    .child(parts::quiet("Linking into project", pal))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(pal.ink))
                            .child(pname),
                    )
                    .child(div().flex_1())
                    .child(parts::ghost(
                        "unlock-add-repo-project",
                        "Change",
                        Action::UnlockAddRepoProject,
                        on_action,
                    )),
            )
        })
        .when(m.locked_project_name.is_none(), |el| {
            el.child(
                v_flex()
                    .gap_1()
                    .child(parts::heading("Project", pal))
                    .when(!m.projects.is_empty(), |box_el| {
                        box_el.child(
                            h_flex()
                                .gap_2()
                                .flex_wrap()
                                .child({
                                    let selected = m.selected_project.is_none();
                                    let cb = on_action.clone();
                                    Button::new("add-repo-proj-new")
                                        .xsmall()
                                        .outline()
                                        .label("+ New project")
                                        .when(selected, |b| b.primary())
                                        .on_click(move |_, window, cx| {
                                            cb.emit(Action::SetAddRepoProject(None), window, cx)
                                        })
                                })
                                .children(m.projects.iter().map(|p| {
                                    let cb = on_action.clone();
                                    let id = p.id.clone();
                                    Button::new(SharedString::from(format!(
                                        "add-repo-proj-{}",
                                        p.id
                                    )))
                                    .xsmall()
                                    .outline()
                                    .label(p.name.clone())
                                    .when(p.selected, |b| b.primary())
                                    .on_click(move |_, window, cx| {
                                        cb.emit(
                                            Action::SetAddRepoProject(Some(id.clone())),
                                            window,
                                            cx,
                                        )
                                    })
                                })),
                        )
                    })
                    .when(m.selected_project.is_none(), |box_el| {
                        box_el.child(project_input)
                    }),
            )
            // Workspace/team only matters when creating a new project; existing projects already
            // belong to a workspace.
            .when(m.selected_project.is_none(), |box_el| {
                box_el.child(
                    v_flex()
                        .gap_1()
                        .child(parts::heading("Workspace", pal))
                        .child(
                            h_flex()
                                .gap_2()
                                .flex_wrap()
                                .child({
                                    let selected = m.selected_team.is_none();
                                    let cb = on_action.clone();
                                    Button::new("add-repo-team-local")
                                        .small()
                                        .outline()
                                        .label("Local only")
                                        .when(selected, |b| b.primary())
                                        .on_click(move |_, window, cx| {
                                            cb.emit(Action::SetAddRepoTeam(None), window, cx)
                                        })
                                })
                                .children(m.teams.iter().map(|t| {
                                    let selected = m.selected_team.as_deref() == Some(t.id.as_str());
                                    let cb = on_action.clone();
                                    let id = t.id.clone();
                                    let label = if t.is_personal {
                                        format!("{} (Personal)", t.name)
                                    } else {
                                        t.name.clone()
                                    };
                                    Button::new(SharedString::from(format!(
                                        "add-repo-team-{}",
                                        t.id
                                    )))
                                    .small()
                                    .outline()
                                    .label(label)
                                    .when(selected, |b| b.primary())
                                    .on_click(move |_, window, cx| {
                                        cb.emit(
                                            Action::SetAddRepoTeam(Some(id.clone())),
                                            window,
                                            cx,
                                        )
                                    })
                                })),
                        ),
                )
            })
        })
        .child(
            h_flex()
                .px_3()
                .py_2()
                .gap_2()
                .items_center()
                .rounded(brand::RADIUS_CONTROL)
                .bg(c(pal.surface))
                .border_1()
                .border_color(c(pal.line))
                .text_size(brand::TEXT_12)
                .child(parts::quiet(team_label.to_owned(), pal))
                .child(parts::quiet("→", pal))
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c(pal.ink))
                        .child(project_label.to_owned()),
                )
                .child(parts::quiet("↔", pal))
                .child(parts::mono(folder_short.to_owned(), pal).truncate()),
        )
        .child(
            v_flex()
                .gap_1()
                .child(h_flex().child(parts::ghost(
                    "toggle-cli-cmd",
                    if m.show_cli {
                        "Hide CLI equivalent"
                    } else {
                        "Show CLI equivalent"
                    },
                    Action::ToggleAddRepoCli,
                    on_action,
                )))
                .when(m.show_cli, |el| {
                    el.child(parts::copyable("add-repo-cli", &m.cli_command, pal, on_action))
                }),
        )
        .when_some(m.error.clone(), |el, err| {
            el.child(parts::banner("add-repo-error", &err, Tone::Stop, pal))
        })
        .into_any_element()
}

fn add_repo_modal(
    m: &AddRepoModalProps,
    pal: &Palette,
    slots: &mut UiSlots,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let close_cb = on_action.clone();
    let submit_cb = on_action.clone();
    div()
        .id("add-repo-backdrop")
        .absolute()
        .inset_0()
        .bg(brand::backdrop(pal.dark))
        .flex()
        .items_center()
        .justify_center()
        .on_click(move |_, window, cx| close_cb.emit(Action::CloseAddRepo, window, cx))
        .child(
            v_flex()
                .id("add-repo-modal")
                .test_support()
                .role(Role::Dialog)
                .aria_label("Add repository or folder")
                .w(px(540.))
                .max_h(px(620.))
                .rounded(brand::RADIUS_OVERLAY)
                .bg(brand::floating_bg(pal.dark))
                .border_1()
                .border_color(brand::floating_rim(pal.dark))
                .shadow_lg()
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(
                    h_flex()
                        .px_4()
                        .py_3()
                        .items_center()
                        .justify_between()
                        .border_b_1()
                        .border_color(c(pal.line))
                        .child(parts::title(
                            match &m.locked_project_name {
                                Some(name) => format!("Link repository to {name}"),
                                None => "Link repository or folder".into(),
                            },
                            pal,
                        ))
                        .child(parts::ghost(
                            "close-add-repo",
                            "Close",
                            Action::CloseAddRepo,
                            on_action,
                        )),
                )
                .child(
                    div()
                        .id("add-repo-scroll")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .p_4()
                        .child(add_repo_body(m, pal, slots, on_action)),
                )
                .child(
                    h_flex()
                        .px_4()
                        .py_3()
                        .gap_2()
                        .justify_end()
                        .bg(c(pal.surface))
                        .border_t_1()
                        .border_color(c(pal.line))
                        .child(parts::ghost(
                            "cancel-add-repo",
                            "Cancel",
                            Action::CloseAddRepo,
                            on_action,
                        ))
                        .child(
                            Button::new("submit-add-repo")
                                .primary()
                                .small()
                                .label(match &m.locked_project_name {
                                    Some(name) => format!("Link to {name}"),
                                    None => "Link folder".into(),
                                })
                                .loading(m.busy)
                                .disabled(!m.can_submit)
                                .on_click(move |_, window, cx| {
                                    submit_cb.emit(Action::SubmitAddRepo, window, cx)
                                }),
                        ),
                ),
        )
        .into_any_element()
}

fn create_team_modal(
    m: &CreateTeamModalProps,
    pal: &Palette,
    slots: &mut UiSlots,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let close_cb = on_action.clone();
    let submit_cb = on_action.clone();
    let name_input = input_box(
        slots.try_take("create-team-name"),
        &m.name,
        "e.g. Acme Engineering",
        pal,
    );
    div()
        .id("create-team-backdrop")
        .absolute()
        .inset_0()
        .bg(brand::backdrop(pal.dark))
        .flex()
        .items_center()
        .justify_center()
        .on_click(move |_, window, cx| close_cb.emit(Action::CloseCreateTeam, window, cx))
        .child(
            v_flex()
                .id("create-team-modal")
                .test_support()
                .role(Role::Dialog)
                .aria_label("Create team")
                .w(px(420.))
                .rounded(brand::RADIUS_OVERLAY)
                .bg(brand::floating_bg(pal.dark))
                .border_1()
                .border_color(brand::floating_rim(pal.dark))
                .shadow_lg()
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(
                    h_flex()
                        .px_4()
                        .py_3()
                        .items_center()
                        .justify_between()
                        .border_b_1()
                        .border_color(c(pal.line))
                        .child(parts::title("Create team", pal))
                        .child(parts::ghost(
                            "close-create-team",
                            "Close",
                            Action::CloseCreateTeam,
                            on_action,
                        )),
                )
                .child(
                    v_flex()
                        .p_4()
                        .gap_3()
                        .child(parts::quiet(
                            "Teams share projects, plans, and live session status across your machines and teammates.",
                            pal,
                        ))
                        .when(!m.signed_in, |el| {
                            el.child(parts::banner(
                                "create-team-signin",
                                "Sign in with GitHub in Settings → Account before creating a team.",
                                Tone::Wait,
                                pal,
                            ))
                        })
                        .child(
                            v_flex()
                                .gap_1()
                                .child(parts::heading("Team name", pal))
                                .child(name_input),
                        )
                        .when_some(m.error.clone(), |el, err| {
                            el.child(parts::banner("create-team-error", &err, Tone::Stop, pal))
                        }),
                )
                .child(
                    h_flex()
                        .px_4()
                        .py_3()
                        .gap_2()
                        .justify_end()
                        .bg(c(pal.surface))
                        .border_t_1()
                        .border_color(c(pal.line))
                        .child(parts::ghost(
                            "cancel-create-team",
                            "Cancel",
                            Action::CloseCreateTeam,
                            on_action,
                        ))
                        .child(
                            Button::new("submit-create-team")
                                .primary()
                                .small()
                                .label("Create team")
                                .loading(m.busy)
                                .disabled(!m.signed_in || m.busy || m.name.trim().is_empty())
                                .on_click(move |_, window, cx| {
                                    submit_cb.emit(Action::CreateTeam, window, cx)
                                }),
                        ),
                ),
        )
        .into_any_element()
}

fn new_file_modal(
    m: &NewFileModalProps,
    pal: &Palette,
    slots: &mut UiSlots,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let close_cb = on_action.clone();
    let submit_cb = on_action.clone();
    let path_input = input_box(
        slots.try_take("new-file-path"),
        &m.path,
        "notes/architecture.md",
        pal,
    );
    let content_input = input_box(
        slots.try_take("new-file-content"),
        &m.content,
        "Optional first line or heading",
        pal,
    );
    div()
        .id("new-file-backdrop")
        .absolute()
        .inset_0()
        .bg(brand::backdrop(pal.dark))
        .flex()
        .items_center()
        .justify_center()
        .on_click(move |_, window, cx| close_cb.emit(Action::CloseNewFile, window, cx))
        .child(
            v_flex()
                .id("new-file-modal")
                .test_support()
                .role(Role::Dialog)
                .aria_label("New project file")
                .w(px(440.))
                .rounded(brand::RADIUS_OVERLAY)
                .bg(brand::floating_bg(pal.dark))
                .border_1()
                .border_color(brand::floating_rim(pal.dark))
                .shadow_lg()
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(
                    h_flex()
                        .px_4()
                        .py_3()
                        .items_center()
                        .justify_between()
                        .border_b_1()
                        .border_color(c(pal.line))
                        .child(parts::title(format!("New file in {}", m.project_name), pal))
                        .child(parts::ghost(
                            "close-new-file",
                            "Close",
                            Action::CloseNewFile,
                            on_action,
                        )),
                )
                .child(
                    v_flex()
                        .p_4()
                        .gap_3()
                        .child(
                            v_flex()
                                .gap_1()
                                .child(parts::heading("Path", pal))
                                .child(path_input)
                                .child(parts::quiet(
                                    "Put files under personal/ to keep them private to you.",
                                    pal,
                                )),
                        )
                        .child(
                            v_flex()
                                .gap_1()
                                .child(parts::heading("Initial text", pal))
                                .child(content_input),
                        )
                        .when_some(m.error.clone(), |el, err| {
                            el.child(parts::banner("new-file-error", &err, Tone::Stop, pal))
                        }),
                )
                .child(
                    h_flex()
                        .px_4()
                        .py_3()
                        .gap_2()
                        .justify_end()
                        .bg(c(pal.surface))
                        .border_t_1()
                        .border_color(c(pal.line))
                        .child(parts::ghost(
                            "cancel-new-file",
                            "Cancel",
                            Action::CloseNewFile,
                            on_action,
                        ))
                        .child(
                            Button::new("submit-new-file")
                                .primary()
                                .small()
                                .label("Create file")
                                .loading(m.busy)
                                .disabled(m.busy || m.path.trim().is_empty())
                                .on_click(move |_, window, cx| {
                                    submit_cb.emit(Action::CreateNewFile, window, cx)
                                }),
                        ),
                ),
        )
        .into_any_element()
}

fn new_plan_modal(
    m: &NewPlanModalProps,
    pal: &Palette,
    slots: &mut UiSlots,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let close_cb = on_action.clone();
    let x_cb = on_action.clone();
    let save_cb = on_action.clone();
    let launch_cb = on_action.clone();
    let priv_cb = on_action.clone();
    let team_cb = on_action.clone();
    let link_cb = on_action.clone();
    let ok = pal.signal(Tone::Ok);
    let title_slot = slots.try_take("new-plan-title").unwrap_or_else(|| {
        let shown = if m.title.is_empty() {
            "Plan title — what are you building?"
        } else {
            m.title.as_str()
        };
        div()
            .w_full()
            .py(px(4.))
            .text_size(px(16.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(c(if m.title.is_empty() {
                pal.ink_3
            } else {
                pal.ink
            }))
            .truncate()
            .child(shown.to_owned())
            .into_any_element()
    });
    let steps_slot = slots.try_take("new-plan-steps").unwrap_or_else(|| {
        let shown = if m.steps.is_empty() {
            "Outline the goal, paste Markdown, or list steps (one per line)…"
        } else {
            m.steps.as_str()
        };
        div()
            .w_full()
            .min_h(px(136.))
            .text_size(brand::TEXT_13)
            .text_color(c(if m.steps.is_empty() {
                pal.ink_3
            } else {
                pal.ink_2
            }))
            .child(shown.to_owned())
            .into_any_element()
    });
    let has_title = !m.title.trim().is_empty();
    let status_text = if m.parsed_step_count == 1 {
        "1 step".to_owned()
    } else if m.parsed_step_count > 1 {
        format!("{} steps", m.parsed_step_count)
    } else if m.custom_markdown {
        "Markdown plan".to_owned()
    } else if has_title {
        "Blank draft — provider will outline steps".to_owned()
    } else {
        "One step per line, paste Markdown, or leave blank to plan with your provider".to_owned()
    };
    let can_submit = m.can_submit;
    let launch_label = if m.busy {
        "Starting…".to_owned()
    } else {
        format!("Start in {}", m.selected_provider_name)
    };
    div()
        .id("new-plan-backdrop")
        .absolute()
        .inset_0()
        .bg(brand::backdrop(pal.dark))
        .flex()
        .items_center()
        .justify_center()
        .on_click(move |_, window, cx| close_cb.emit(Action::CloseNewPlan, window, cx))
        .child(
            v_flex()
                .id("new-plan-modal")
                .test_support()
                .role(Role::Dialog)
                .aria_label("New plan")
                .w(px(580.))
                .rounded(brand::RADIUS_OVERLAY)
                .bg(brand::floating_bg(pal.dark))
                .border_1()
                .border_color(brand::floating_rim(pal.dark))
                .shadow_lg()
                .overflow_hidden()
                .on_click(|_, _, cx| cx.stop_propagation())
                // Top context bar: calm project pills + team visibility toggle (when applicable) + icon close
                .child(
                    h_flex()
                        .px_5()
                        .py_3()
                        .gap_2()
                        .items_center()
                        .border_b_1()
                        .border_color(c(pal.line))
                        .when(m.projects.is_empty(), |el| {
                            el.child(parts::title("New plan", pal))
                        })
                        .when(!m.projects.is_empty(), |el| {
                            el.child(UiIcon::muted("folder", 13.))
                                .child(h_flex().gap_1().flex_wrap().flex_1().min_w_0().children(
                                    m.projects.iter().enumerate().map(|(i, p)| {
                                        let cb = on_action.clone();
                                        let id = p.id.clone();
                                        let selected = p.selected;
                                        h_flex()
                                            .id(("new-plan-proj", i))
                                            .h(px(26.))
                                            .px(px(7.))
                                            .gap(px(6.))
                                            .items_center()
                                            .rounded(brand::RADIUS_CONTROL)
                                            .text_size(brand::TEXT_12)
                                            .cursor_pointer()
                                            .when(selected, |s| {
                                                s.bg(c(pal.surface_2))
                                                    .text_color(c(pal.ink))
                                                    .font_weight(FontWeight::MEDIUM)
                                            })
                                            .when(!selected, |s| {
                                                s.text_color(c(pal.ink_3))
                                                    .hover(|st| {
                                                        st.bg(c(pal.surface))
                                                            .text_color(c(pal.ink))
                                                    })
                                            })
                                            .on_click(move |_, window, cx| {
                                                cb.emit(
                                                    Action::SetNewPlanProject(id.clone()),
                                                    window,
                                                    cx,
                                                )
                                            })
                                            .child(ProjectBadge::new(p.name.clone(), 16.))
                                            .child(p.name.clone())
                                    }),
                                ))
                        })
                        .when(m.projects.is_empty(), |el| el.child(div().flex_1()))
                        .when(m.selected_project_is_team, |el| {
                            el.child(
                                h_flex()
                                    .flex_none()
                                    .p(px(2.))
                                    .gap(px(2.))
                                    .rounded(brand::RADIUS_ROW)
                                    .bg(c(pal.surface))
                                    .child(
                                        h_flex()
                                            .id("new-plan-private")
                                            .h(px(22.))
                                            .px(px(8.))
                                            .items_center()
                                            .rounded(brand::RADIUS_CONTROL)
                                            .text_size(brand::TEXT_12)
                                            .cursor_pointer()
                                            .when(!m.shared, |s| {
                                                s.bg(c(pal.surface_2))
                                                    .text_color(c(pal.ink))
                                                    .font_weight(FontWeight::MEDIUM)
                                            })
                                            .when(m.shared, |s| {
                                                s.text_color(c(pal.ink_3))
                                                    .hover(|st| st.text_color(c(pal.ink)))
                                            })
                                            .on_click(move |_, window, cx| {
                                                priv_cb.emit(
                                                    Action::SetNewPlanShared(false),
                                                    window,
                                                    cx,
                                                )
                                            })
                                            .child("Private"),
                                    )
                                    .child(
                                        h_flex()
                                            .id("new-plan-shared")
                                            .h(px(22.))
                                            .px(px(8.))
                                            .items_center()
                                            .rounded(brand::RADIUS_CONTROL)
                                            .text_size(brand::TEXT_12)
                                            .cursor_pointer()
                                            .when(m.shared, |s| {
                                                s.bg(c(pal.surface_2))
                                                    .text_color(c(pal.ink))
                                                    .font_weight(FontWeight::MEDIUM)
                                            })
                                            .when(!m.shared, |s| {
                                                s.text_color(c(pal.ink_3))
                                                    .hover(|st| st.text_color(c(pal.ink)))
                                            })
                                            .on_click(move |_, window, cx| {
                                                team_cb.emit(
                                                    Action::SetNewPlanShared(true),
                                                    window,
                                                    cx,
                                                )
                                            })
                                            .child("Team"),
                                    ),
                            )
                        })
                        .child(
                            div()
                                .id("close-new-plan")
                                .flex_none()
                                .w(px(26.))
                                .h(px(26.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(brand::RADIUS_CONTROL)
                                .cursor_pointer()
                                .hover(|st| st.bg(c(pal.surface_2)))
                                .on_click(move |_, window, cx| {
                                    x_cb.emit(Action::CloseNewPlan, window, cx)
                                })
                                .child(UiIcon::muted("close", 13.)),
                        ),
                )
                // Composer body: borderless document-first writing canvas
                .child(
                    v_flex()
                        .px_5()
                        .pt_4()
                        .pb_3()
                        .gap_3()
                        .when(m.projects.is_empty(), |el| {
                            el.child(parts::banner(
                                "new-plan-no-project",
                                "Link a repository or folder first to create a project plan.",
                                Tone::Wait,
                                pal,
                            ))
                            .child(h_flex().child(
                                Button::new("new-plan-link-repo")
                                    .primary()
                                    .small()
                                    .label("+ Add repo")
                                    .on_click(move |_, window, cx| {
                                        link_cb.emit(Action::CloseNewPlan, window, cx);
                                        link_cb.emit(Action::OpenAddRepo, window, cx);
                                    }),
                            ))
                        })
                        .when(!m.projects.is_empty(), |el| {
                            el.child(
                                v_flex()
                                    .gap_2()
                                    .child(div().w_full().child(title_slot))
                                    .child(div().w_full().h(px(1.)).bg(c(pal.line))),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .min_h(px(152.))
                                    .px_1()
                                    .py_1()
                                    .rounded(brand::RADIUS_PANEL)
                                    .bg(c(pal.ground))
                                    .border_1()
                                    .border_color(c(pal.line))
                                    .child(steps_slot),
                            )
                            .child(
                                h_flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_3()
                                    .min_w_0()
                                    .child(
                                        h_flex()
                                            .gap(px(6.))
                                            .items_center()
                                            .min_w_0()
                                            .flex_1()
                                            .when(m.parsed_step_count > 0, |row| {
                                                row.child(
                                                    div()
                                                        .flex_none()
                                                        .w(px(6.))
                                                        .h(px(6.))
                                                        .rounded_full()
                                                        .bg(c(ok.mark)),
                                                )
                                            })
                                            .child(
                                                div()
                                                    .flex_none()
                                                    .text_size(brand::TEXT_12)
                                                    .text_color(c(if m.parsed_step_count > 0 {
                                                        pal.ink_2
                                                    } else {
                                                        pal.ink_3
                                                    }))
                                                    .child(status_text),
                                            )
                                            .when(has_title, |row| {
                                                row.child(
                                                    div()
                                                        .flex_none()
                                                        .text_size(brand::TEXT_12)
                                                        .text_color(c(pal.ink_3))
                                                        .child("·"),
                                                )
                                                .child(
                                                    parts::mono(m.preview_path.clone(), pal)
                                                        .text_color(c(pal.ink_3))
                                                        .min_w_0()
                                                        .truncate(),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_size(brand::TEXT_12)
                                            .text_color(c(pal.ink_3))
                                            .child("⌘↵"),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .pt_1()
                                    .gap_2()
                                    .items_center()
                                    .flex_wrap()
                                    .child(
                                        div()
                                            .text_size(brand::TEXT_12)
                                            .text_color(c(pal.ink_3))
                                            .child("Run with"),
                                    )
                                    .children(m.providers.iter().enumerate().map(|(i, p)| {
                                        let cb = on_action.clone();
                                        let w = p.word.clone();
                                        let selected = p.selected;
                                        let connected = p.connected;
                                        h_flex()
                                            .id(("new-plan-prov", i))
                                            .h(px(28.))
                                            .px(px(10.))
                                            .gap(px(6.))
                                            .items_center()
                                            .rounded(brand::RADIUS_CONTROL)
                                            .border_1()
                                            .cursor_pointer()
                                            .text_size(brand::TEXT_12)
                                            .when(selected, |el| {
                                                el.bg(c(pal.surface_2))
                                                    .border_color(c(pal.line_strong))
                                                    .text_color(c(pal.ink))
                                                    .font_weight(FontWeight::MEDIUM)
                                            })
                                            .when(!selected, |el| {
                                                el.bg(c(pal.surface))
                                                    .border_color(c(pal.line))
                                                    .text_color(c(pal.ink_2))
                                                    .hover(|st| {
                                                        st.bg(c(pal.surface_2))
                                                            .text_color(c(pal.ink))
                                                    })
                                            })
                                            .when(!connected && !selected, |el| el.opacity(0.5))
                                            .on_click(move |_, window, cx| {
                                                cb.emit(
                                                    Action::SetNewPlanProvider(w.clone()),
                                                    window,
                                                    cx,
                                                )
                                            })
                                            .child(ProviderIcon::new(p.word.clone(), 13.))
                                            .child(p.label.clone())
                                            .when(connected, |el| {
                                                el.child(
                                                    div()
                                                        .w(px(5.))
                                                        .h(px(5.))
                                                        .rounded_full()
                                                        .bg(c(ok.mark)),
                                                )
                                            })
                                    })),
                            )
                        })
                        .when_some(m.error.clone(), |el, err| {
                            el.child(parts::banner("new-plan-error", &err, Tone::Stop, pal))
                        }),
                )
                // Footer bar: honest launch hint on left + Save draft & primary [Icon] Start CTA on right
                .child(
                    h_flex()
                        .px_5()
                        .py_3()
                        .gap_3()
                        .items_center()
                        .justify_between()
                        .bg(c(pal.surface))
                        .border_t_1()
                        .border_color(c(pal.line))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .text_size(brand::TEXT_12)
                                .text_color(c(pal.ink_3))
                                .truncate()
                                .child(m.launch_hint.clone()),
                        )
                        .child(
                            h_flex()
                                .flex_none()
                                .gap_2()
                                .items_center()
                                .child(
                                    Button::new("save-new-plan")
                                        .ghost()
                                        .small()
                                        .label("Save draft")
                                        .disabled(!can_submit)
                                        .on_click(move |_, window, cx| {
                                            save_cb.emit(Action::CreateNewPlan(false), window, cx)
                                        }),
                                )
                                .child(
                                    h_flex()
                                        .id("launch-new-plan")
                                        .h(px(30.))
                                        .px_3()
                                        .gap(px(6.))
                                        .items_center()
                                        .rounded(brand::RADIUS_CONTROL)
                                        .bg(c(pal.ink))
                                        .text_color(c(pal.on_ink))
                                        .text_size(brand::TEXT_12)
                                        .font_weight(FontWeight::MEDIUM)
                                        .when(can_submit, |el| {
                                            el.cursor_pointer()
                                                .hover(|st| st.opacity(0.88))
                                                .on_click(move |_, window, cx| {
                                                    launch_cb.emit(
                                                        Action::CreateNewPlan(true),
                                                        window,
                                                        cx,
                                                    )
                                                })
                                        })
                                        .when(!can_submit, |el| el.opacity(0.4))
                                        .child(ProviderIcon::new(
                                            m.selected_provider_word.clone(),
                                            13.,
                                        ))
                                        .child(launch_label),
                                ),
                        ),
                ),
        )
        .into_any_element()
}

fn new_project_modal(
    m: &NewProjectModalProps,
    pal: &Palette,
    slots: &mut UiSlots,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let close_cb = on_action.clone();
    let x_cb = on_action.clone();
    let submit_cb = on_action.clone();
    let local_cb = on_action.clone();
    let track_cb = on_action.clone();
    let ok = pal.signal(Tone::Ok);
    let name_input = input_box(
        slots.try_take("new-project-name"),
        &m.name,
        "e.g. Rondun, Mobile App, Q1 Launch",
        pal,
    );
    div()
        .id("new-project-backdrop")
        .absolute()
        .inset_0()
        .bg(brand::backdrop(pal.dark))
        .flex()
        .items_center()
        .justify_center()
        .on_click(move |_, window, cx| close_cb.emit(Action::CloseNewProject, window, cx))
        .child(
            v_flex()
                .id("new-project-modal")
                .test_support()
                .role(Role::Dialog)
                .aria_label("New project")
                .w(px(500.))
                .rounded(brand::RADIUS_OVERLAY)
                .bg(brand::floating_bg(pal.dark))
                .border_1()
                .border_color(brand::floating_rim(pal.dark))
                .shadow_lg()
                .overflow_hidden()
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(
                    h_flex()
                        .px_5()
                        .py_3()
                        .items_center()
                        .justify_between()
                        .border_b_1()
                        .border_color(c(pal.line))
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .when(!m.name.trim().is_empty(), |el| {
                                    el.child(ProjectBadge::new(m.name.clone(), 20.))
                                })
                                .child(parts::title("New project", pal)),
                        )
                        .child(
                            div()
                                .id("close-new-project")
                                .w(px(26.))
                                .h(px(26.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(brand::RADIUS_CONTROL)
                                .cursor_pointer()
                                .hover(|st| st.bg(c(pal.surface_2)))
                                .on_click(move |_, window, cx| {
                                    x_cb.emit(Action::CloseNewProject, window, cx)
                                })
                                .child(UiIcon::muted("close", 13.)),
                        ),
                )
                .child(
                    v_flex()
                        .px_5()
                        .py_4()
                        .gap_4()
                        .child(
                            v_flex()
                                .gap_1()
                                .child(parts::heading("Project name", pal))
                                .child(name_input),
                        )
                        .when(!m.teams.is_empty(), |el| {
                            el.child(
                                v_flex()
                                    .gap_1()
                                    .child(parts::heading("Workspace", pal))
                                    .child(
                                        h_flex()
                                            .gap_1()
                                            .flex_wrap()
                                            .child(
                                                Button::new("new-proj-team-local")
                                                    .xsmall()
                                                    .label("Local only")
                                                    .when(m.selected_team.is_none(), |b| b.primary())
                                                    .on_click(move |_, window, cx| {
                                                        local_cb.emit(
                                                            Action::SetNewProjectTeam(None),
                                                            window,
                                                            cx,
                                                        )
                                                    }),
                                            )
                                            .children(m.teams.iter().enumerate().map(|(i, t)| {
                                                let cb = on_action.clone();
                                                let tid = t.id.clone();
                                                let selected = m.selected_team.as_deref()
                                                    == Some(t.id.as_str());
                                                Button::new(("new-proj-team", i))
                                                    .xsmall()
                                                    .label(t.name.clone())
                                                    .when(selected, |b| b.primary())
                                                    .on_click(move |_, window, cx| {
                                                        cb.emit(
                                                            Action::SetNewProjectTeam(Some(
                                                                tid.clone(),
                                                            )),
                                                            window,
                                                            cx,
                                                        )
                                                    })
                                            })),
                                    ),
                            )
                        })
                        .child(
                            v_flex()
                                .gap_2()
                                .child(
                                    h_flex()
                                        .items_center()
                                        .justify_between()
                                        .child(parts::heading("Repositories", pal))
                                        .child(parts::quiet(
                                            "Group one or more repos to share plans & docs",
                                            pal,
                                        )),
                                )
                                .when(m.repos.is_empty(), |b| {
                                    b.child(parts::quiet(
                                        "No repositories tracked on this computer yet. Track a folder below or start a session with a connected provider.",
                                        pal,
                                    ))
                                })
                                .when(!m.repos.is_empty(), |b| {
                                    b.child(
                                        v_flex()
                                            .id("new-project-repos")
                                            .max_h(px(210.))
                                            .overflow_y_scroll()
                                            .gap_1()
                                            .children(m.repos.iter().enumerate().map(|(i, r)| {
                                                let cb = on_action.clone();
                                                let rid = r.id.clone();
                                                let selected = r.selected;
                                                h_flex()
                                                    .id(("new-proj-repo", i))
                                                    .px_3()
                                                    .py_2()
                                                    .gap_2()
                                                    .items_center()
                                                    .rounded(brand::RADIUS_ROW)
                                                    .border_1()
                                                    .cursor_pointer()
                                                    .when(selected, |row| {
                                                        row.bg(c(pal.surface_2))
                                                            .border_color(c(pal.line_strong))
                                                    })
                                                    .when(!selected, |row| {
                                                        row.bg(c(pal.surface))
                                                            .border_color(c(pal.line))
                                                            .hover(|st| st.bg(c(pal.surface_2)))
                                                    })
                                                    .on_click(move |_, window, cx| {
                                                        cb.emit(
                                                            Action::ToggleNewProjectRepo(
                                                                rid.clone(),
                                                            ),
                                                            window,
                                                            cx,
                                                        )
                                                    })
                                                    .child(
                                                        div()
                                                            .size(px(16.))
                                                            .flex_none()
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .rounded(px(4.))
                                                            .border_1()
                                                            .border_color(c(if selected {
                                                                ok.mark
                                                            } else {
                                                                pal.line_strong
                                                            }))
                                                            .when(selected, |box_el| {
                                                                box_el
                                                                    .bg(c(ok.wash))
                                                                    .child(UiIcon::new("check", 11.))
                                                            }),
                                                    )
                                                    .child(UiIcon::muted(
                                                        if r.is_git { "repo" } else { "folder" },
                                                        13.,
                                                    ))
                                                    .child(
                                                        v_flex()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .child(
                                                                h_flex()
                                                                    .gap_2()
                                                                    .items_center()
                                                                    .child(
                                                                        div()
                                                                            .font_weight(
                                                                                FontWeight::MEDIUM,
                                                                            )
                                                                            .text_color(c(pal.ink))
                                                                            .child(r.name.clone()),
                                                                    )
                                                                    .when_some(
                                                                        r.current_project.clone(),
                                                                        |row, cur| {
                                                                            row.child(
                                                                                div()
                                                                                    .px(px(5.))
                                                                                    .py(px(1.))
                                                                                    .rounded(brand::RADIUS_CONTROL)
                                                                                    .bg(c(pal.ground))
                                                                                    .text_size(px(10.5))
                                                                                    .text_color(c(pal.ink_3))
                                                                                    .child(format!(
                                                                                        "in {cur}"
                                                                                    )),
                                                                            )
                                                                        },
                                                                    ),
                                                            )
                                                            .child(
                                                                parts::mono(
                                                                    r.source_label.clone(),
                                                                    pal,
                                                                )
                                                                .truncate(),
                                                            ),
                                                    )
                                            })),
                                    )
                                })
                                .child(
                                    h_flex().pt_1().child(
                                        Button::new("new-proj-track-folder")
                                            .ghost()
                                            .xsmall()
                                            .label("Folder not listed? Track from disk…")
                                            .on_click(move |_, window, cx| {
                                                track_cb.emit(
                                                    Action::TrackFolderForNewProject,
                                                    window,
                                                    cx,
                                                )
                                            }),
                                    ),
                                ),
                        )
                        .when_some(m.error.clone(), |el, err| {
                            el.child(parts::banner("new-project-error", &err, Tone::Stop, pal))
                        }),
                )
                .child(
                    h_flex()
                        .px_5()
                        .py_3()
                        .gap_2()
                        .justify_end()
                        .bg(c(pal.surface))
                        .border_t_1()
                        .border_color(c(pal.line))
                        .child(parts::ghost(
                            "cancel-new-project",
                            "Cancel",
                            Action::CloseNewProject,
                            on_action,
                        ))
                        .child(
                            Button::new("submit-new-project")
                                .primary()
                                .small()
                                .label("Create project")
                                .loading(m.busy)
                                .disabled(!m.can_submit)
                                .on_click(move |_, window, cx| {
                                    submit_cb.emit(Action::SubmitNewProject, window, cx)
                                }),
                        ),
                ),
        )
        .into_any_element()
}

/// A row of a few choices: the selected one stands out.
pub(crate) fn choices(
    id: &str,
    list: &[ChoiceProps],
    enabled: bool,
    action: fn(String) -> Action,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    h_flex()
        .gap_1()
        .flex_wrap()
        .children(list.iter().map(|ch| {
            let cb = on_action.clone();
            let word = ch.word.clone();
            Button::new(SharedString::from(format!("{id}-{}", ch.word)))
                .xsmall()
                .label(ch.label.clone())
                .when(ch.selected, |b| b.primary())
                .disabled(!enabled)
                .on_click(move |_, window, cx| cb.emit(action(word.clone()), window, cx))
        }))
        .into_any_element()
}

/// One repository of the one list: ticked or not, and once sent what happened with it.
fn move_repo_row(
    r: &MoveRepoProps,
    locked: bool,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let ok = pal.signal(Tone::Ok);
    let cb = on_action.clone();
    let rid = r.id.clone();
    let tone = pal.signal(r.tone);
    v_flex()
        .id(SharedString::from(format!("move-repo-{}", r.id)))
        .test_support()
        .role(Role::Group)
        .aria_label(SharedString::from(match &r.outcome {
            Some(o) => format!("{}: {o}", r.name),
            None => r.name.clone(),
        }))
        .px_3()
        .py_2()
        .gap_1()
        .rounded(brand::RADIUS_ROW)
        .border_1()
        .border_color(c(pal.line))
        .bg(c(if r.ticked && !locked {
            pal.surface_2
        } else {
            pal.surface
        }))
        .when(!locked, |row| {
            row.cursor_pointer().on_click(move |_, window, cx| {
                cb.emit(Action::ToggleMoveRepo(rid.clone()), window, cx)
            })
        })
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .when(r.outcome.is_none(), |row| {
                    row.child(
                        div()
                            .size(px(16.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(4.))
                            .border_1()
                            .border_color(c(if r.ticked { ok.mark } else { pal.line_strong }))
                            .when(r.ticked, |b| {
                                b.bg(c(ok.wash)).child(UiIcon::new("check", 11.))
                            }),
                    )
                })
                .child(UiIcon::muted("repo", 13.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c(pal.ink))
                        .child(r.name.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(brand::TEXT_12)
                        .text_color(c(pal.ink_3))
                        .child(r.from.clone()),
                )
                .when_some(r.outcome.clone(), |row, o| {
                    row.child(
                        h_flex()
                            .flex_none()
                            .gap(px(6.))
                            .items_center()
                            .child(div().size(px(7.)).rounded_full().bg(c(tone.mark)))
                            .child(
                                div()
                                    .text_size(brand::TEXT_12)
                                    .text_color(c(tone.text))
                                    .child(o),
                            ),
                    )
                }),
        )
        .when_some(r.refused.clone(), |el, why| {
            el.child(parts::quiet(why, pal).text_color(c(tone.text)))
        })
        .when_some(r.switch.clone(), |el, a| {
            el.child(
                h_flex().child(
                    parts::plain(
                        SharedString::from(format!("answer-{}", a.id)),
                        a.label.clone(),
                        a.action.clone(),
                        on_action,
                    )
                    .disabled(!a.enabled),
                ),
            )
        })
        .into_any_element()
}

/// The one list: where to, the repositories that can move (all ticked), what teammates see,
/// and one button. Sent, each repository says what happened.
fn move_list_modal(m: &MoveListProps, pal: &Palette, on_action: &UiCallback<Action>) -> AnyElement {
    let close_cb = on_action.clone();
    let x_cb = on_action.clone();
    let send_cb = on_action.clone();
    let locked = m.answered || m.busy || m.undo.is_some();
    div()
        .id("move-list-backdrop")
        .absolute()
        .inset_0()
        .bg(brand::backdrop(pal.dark))
        .flex()
        .items_center()
        .justify_center()
        .on_click(move |_, window, cx| close_cb.emit(Action::CloseMoveList, window, cx))
        .child(
            v_flex()
                .id("move-list")
                .test_support()
                .role(Role::Dialog)
                .aria_label(desktop_model::moves::MOVE_TO_A_TEAM)
                .w(px(520.))
                .rounded(brand::RADIUS_OVERLAY)
                .bg(brand::floating_bg(pal.dark))
                .border_1()
                .border_color(brand::floating_rim(pal.dark))
                .shadow_lg()
                .overflow_hidden()
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(
                    h_flex()
                        .px_5()
                        .py_3()
                        .items_center()
                        .justify_between()
                        .border_b_1()
                        .border_color(c(pal.line))
                        .child(parts::title(desktop_model::moves::MOVE_TO_A_TEAM, pal))
                        .child(
                            div()
                                .id("close-move-list")
                                .w(px(26.))
                                .h(px(26.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(brand::RADIUS_CONTROL)
                                .cursor_pointer()
                                .hover(|st| st.bg(c(pal.surface_2)))
                                .on_click(move |_, window, cx| {
                                    x_cb.emit(Action::CloseMoveList, window, cx)
                                })
                                .child(UiIcon::muted("close", 13.)),
                        ),
                )
                .child(
                    v_flex()
                        .px_5()
                        .py_4()
                        .gap_4()
                        .child(
                            v_flex()
                                .gap_1()
                                .child(h_flex().gap_1().flex_wrap().children(m.teams.iter().map(
                                    |t| {
                                        let cb = on_action.clone();
                                        let tid = t.id.clone();
                                        Button::new(SharedString::from(format!(
                                            "move-team-{}",
                                            t.id
                                        )))
                                        .xsmall()
                                        .label(t.name.clone())
                                        .when(t.selected, |b| b.primary())
                                        .disabled(locked || !t.enabled)
                                        .on_click(
                                            move |_, window, cx| {
                                                cb.emit(
                                                    Action::SetMoveTeam(tid.clone()),
                                                    window,
                                                    cx,
                                                )
                                            },
                                        )
                                    },
                                )))
                                .children(m.teams.iter().filter_map(|t| {
                                    t.reason.clone().map(|r| parts::quiet(r, pal))
                                })),
                        )
                        .child(
                            v_flex()
                                .id("move-list-repos")
                                .max_h(px(260.))
                                .overflow_y_scroll()
                                .gap_1()
                                .children(
                                    m.repos
                                        .iter()
                                        .map(|r| move_repo_row(r, locked, pal, on_action)),
                                ),
                        )
                        .when_some(m.history.as_ref(), |el, h| {
                            el.child(
                                h_flex()
                                    .gap_3()
                                    .items_center()
                                    .child(parts::quiet(
                                        desktop_model::moves::HISTORY_QUESTION,
                                        pal,
                                    ))
                                    .child(choices(
                                        "move-history",
                                        h,
                                        !locked,
                                        Action::SetMoveHistory,
                                        on_action,
                                    )),
                            )
                        })
                        .when_some(m.failed.clone(), |el, err| {
                            el.child(parts::banner("move-list-failed", &err, Tone::Stop, pal))
                        }),
                )
                .child(match &m.undo {
                    Some(u) => div()
                        .pt_1()
                        .child(crate::now::undo_line(u, pal, on_action))
                        .into_any_element(),
                    None => h_flex()
                        .px_5()
                        .py_3()
                        .gap_2()
                        .justify_end()
                        .bg(c(pal.surface))
                        .rounded_b(brand::RADIUS_OVERLAY)
                        .border_t_1()
                        .border_color(c(pal.line))
                        .child(parts::ghost(
                            "cancel-move-list",
                            if m.answered { "Done" } else { "Cancel" },
                            Action::CloseMoveList,
                            on_action,
                        ))
                        .when(!m.answered, |el| {
                            el.child(
                                Button::new("send-move-list")
                                    .primary()
                                    .small()
                                    .label(m.button.clone())
                                    .loading(m.busy)
                                    .disabled(!m.can_send)
                                    .on_click(move |_, window, cx| {
                                        send_cb.emit(Action::HoldMove, window, cx)
                                    }),
                            )
                        })
                        .into_any_element(),
                }),
        )
        .into_any_element()
}

/// A row of the team menu: an icon and words; `press` is what it does, `None` drawn off.
fn menu_row(
    id: impl Into<SharedString>,
    label: String,
    press: Option<Action>,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let enabled = press.is_some();
    let cb = on_action.clone();
    h_flex()
        .id(id.into())
        .test_support()
        .aria_label(SharedString::from(label.clone()))
        .h(px(30.))
        .px(px(9.))
        .gap(px(8.))
        .items_center()
        .rounded(brand::RADIUS_ROW)
        .text_size(brand::TEXT_12)
        .font_weight(FontWeight::MEDIUM)
        .text_color(c(if enabled { pal.ink_2 } else { pal.ink_3 }))
        .when_some(press, |el, press| {
            el.cursor_pointer()
                .hover(|s| s.bg(c(pal.surface_2)).text_color(c(pal.ink)))
                .on_click(move |_, window, cx| cb.emit(press.clone(), window, cx))
        })
        .child(UiIcon::muted("team", 13.))
        .child(label)
        .into_any_element()
}

/// "Invite people…" in the team menu: one team's People screen at once; in All workspaces with
/// several teams, the question which; with none, the item drawn off with why.
fn invite_items(
    invite: Option<&InviteMenuProps>,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> Vec<AnyElement> {
    const ID: &str = "popover-invite-people";
    const LABEL: &str = "Invite people…";
    let Some(invite) = invite else {
        return Vec::new();
    };
    if let Some(team) = &invite.team {
        let press = Some(Action::OpenPeople(team.clone()));
        return vec![menu_row(ID, LABEL.into(), press, pal, on_action)];
    }
    if invite.asking {
        let mut rows = vec![
            div()
                .id("popover-invite-which")
                .test_support()
                .aria_label("Invite people to which team?")
                .px(px(9.))
                .pt(px(4.))
                .pb(px(2.))
                .text_size(px(11.))
                .text_color(c(pal.ink_3))
                .child("Invite people to which team?")
                .into_any_element(),
        ];
        rows.extend(invite.choices.iter().map(|t| {
            let press = Some(Action::OpenPeople(t.id.clone()));
            menu_row(
                format!("popover-invite-to-{}", t.id),
                t.name.clone(),
                press,
                pal,
                on_action,
            )
        }));
        return rows;
    }
    if !invite.choices.is_empty() {
        let press = Some(Action::AskInviteTeam);
        return vec![menu_row(ID, LABEL.into(), press, pal, on_action)];
    }
    let mut rows = vec![menu_row(ID, LABEL.into(), None, pal, on_action)];
    if let Some(why) = &invite.reason {
        rows.push(
            div()
                .id("popover-invite-why")
                .test_support()
                .aria_label(SharedString::from(why.clone()))
                .px(px(9.))
                .pb(px(4.))
                .text_size(px(11.))
                .text_color(c(pal.ink_3))
                .child(why.clone())
                .into_any_element(),
        );
    }
    rows
}

fn team_popover(props: &ShellProps, pal: &Palette, on_action: &UiCallback<Action>) -> AnyElement {
    let close_cb = on_action.clone();
    let all_cb = on_action.clone();
    let local_cb = on_action.clone();
    let settings_cb = on_action.clone();
    let create_cb = on_action.clone();
    let invite_cb = on_action.clone();
    let ok = pal.signal(Tone::Ok);
    let all_selected = props.active_team_id.is_none() && !props.local_only_active;
    div()
        .id("team-popover-scrim")
        .absolute()
        .inset_0()
        .on_click(move |_, window, cx| close_cb.emit(Action::CloseTeamMenu, window, cx))
        .child(
            v_flex()
                .id("team-popover")
                .test_support()
                .role(Role::Menu)
                .aria_label("Workspaces")
                .absolute()
                .top(px(58.))
                .left(px(10.))
                .w(px(268.))
                .rounded(brand::RADIUS_OVERLAY)
                .bg(brand::floating_bg(pal.dark))
                .border_1()
                .border_color(brand::floating_rim(pal.dark))
                .shadow_lg()
                .overflow_hidden()
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(
                    v_flex().p(px(5.)).gap(px(1.)).child(
                        h_flex()
                            .id("team-opt-all")
                            .px(px(9.))
                            .py(px(7.))
                            .gap(px(9.))
                            .items_center()
                            .rounded(brand::RADIUS_ROW)
                            .cursor_pointer()
                            .when(all_selected, |el| el.bg(c(pal.surface_2)))
                            .hover(|s| s.bg(c(pal.surface_2)))
                            .on_click(move |_, window, cx| {
                                all_cb.emit(Action::SelectTeam(None), window, cx)
                            })
                            .child(
                                div()
                                    .size(px(22.))
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .justify_center()
                                    .rounded(brand::RADIUS_CONTROL)
                                    .bg(brand::avatar_well(pal.dark))
                                    .child(UiIcon::new("workspaces", 13.)),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_size(brand::TEXT_12)
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(c(pal.ink))
                                            .child("All workspaces"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(c(pal.ink_3))
                                            .child("Personal, teams & local"),
                                    ),
                            )
                            .when(all_selected, |el| {
                                el.child(
                                    div()
                                        .text_color(c(ok.text))
                                        .child(UiIcon::new("check", 13.)),
                                )
                            }),
                    ),
                )
                .child(div().h(px(1.)).mx(px(6.)).bg(c(pal.line)))
                .child(
                    v_flex()
                        .p(px(5.))
                        .gap(px(1.))
                        .children(props.teams.iter().map(|t| {
                            let selected = !props.local_only_active
                                && props.active_team_id.as_deref() == Some(t.id.as_str());
                            let cb = on_action.clone();
                            let tid = t.id.clone();
                            h_flex()
                                .id(SharedString::from(format!("team-opt-{}", t.id)))
                                .px(px(9.))
                                .py(px(7.))
                                .gap(px(9.))
                                .items_center()
                                .rounded(brand::RADIUS_ROW)
                                .cursor_pointer()
                                .when(selected, |el| el.bg(c(pal.surface_2)))
                                .hover(|s| s.bg(c(pal.surface_2)))
                                .on_click(move |_, window, cx| {
                                    cb.emit(Action::SelectTeam(Some(tid.clone())), window, cx)
                                })
                                .child(
                                    div()
                                        .size(px(22.))
                                        .flex()
                                        .flex_none()
                                        .items_center()
                                        .justify_center()
                                        .rounded(brand::RADIUS_CONTROL)
                                        .bg(brand::avatar_well(pal.dark))
                                        .child(UiIcon::new(
                                            if t.is_personal { "user" } else { "team" },
                                            13.,
                                        )),
                                )
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .text_size(brand::TEXT_12)
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(c(pal.ink))
                                                .truncate()
                                                .child(t.name.clone()),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(11.))
                                                .text_color(c(pal.ink_3))
                                                .child(if t.is_personal {
                                                    "Personal workspace".to_owned()
                                                } else {
                                                    format!("Team · {}", t.role)
                                                }),
                                        ),
                                )
                                .when(selected, |el| {
                                    el.child(
                                        div()
                                            .text_color(c(ok.text))
                                            .child(UiIcon::new("check", 13.)),
                                    )
                                })
                        }))
                        .child(
                            h_flex()
                                .id("team-opt-local")
                                .px(px(9.))
                                .py(px(7.))
                                .gap(px(9.))
                                .items_center()
                                .rounded(brand::RADIUS_ROW)
                                .cursor_pointer()
                                .when(props.local_only_active, |el| el.bg(c(pal.surface_2)))
                                .hover(|s| s.bg(c(pal.surface_2)))
                                .on_click(move |_, window, cx| {
                                    local_cb.emit(Action::SelectLocalWorkspace, window, cx)
                                })
                                .child(
                                    div()
                                        .size(px(22.))
                                        .flex()
                                        .flex_none()
                                        .items_center()
                                        .justify_center()
                                        .rounded(brand::RADIUS_CONTROL)
                                        .bg(brand::avatar_well(pal.dark))
                                        .child(UiIcon::new("mac", 13.)),
                                )
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .text_size(brand::TEXT_12)
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(c(pal.ink))
                                                .child("Local only"),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(11.))
                                                .text_color(c(pal.ink_3))
                                                .child("Only on this computer"),
                                        ),
                                )
                                .when(props.local_only_active, |el| {
                                    el.child(
                                        div()
                                            .text_color(c(ok.text))
                                            .child(UiIcon::new("check", 13.)),
                                    )
                                }),
                        ),
                )
                .child(div().h(px(1.)).mx(px(6.)).bg(c(pal.line)))
                .child(
                    v_flex()
                        .p(px(5.))
                        .gap(px(1.))
                        .child(if props.signed_in {
                            h_flex()
                                .id("popover-create-team")
                                .h(px(30.))
                                .px(px(9.))
                                .gap(px(8.))
                                .items_center()
                                .rounded(brand::RADIUS_ROW)
                                .cursor_pointer()
                                .text_size(brand::TEXT_12)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(c(pal.ink_2))
                                .hover(|s| s.bg(c(pal.surface_2)).text_color(c(pal.ink)))
                                .on_click(move |_, window, cx| {
                                    create_cb.emit(Action::OpenCreateTeam, window, cx)
                                })
                                .child(UiIcon::muted("plus", 13.))
                                .child("Create team…")
                                .into_any_element()
                        } else {
                            h_flex()
                                .id("popover-sign-in")
                                .h(px(30.))
                                .px(px(9.))
                                .gap(px(8.))
                                .items_center()
                                .rounded(brand::RADIUS_ROW)
                                .cursor_pointer()
                                .text_size(brand::TEXT_12)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(c(pal.ink_2))
                                .hover(|s| s.bg(c(pal.surface_2)).text_color(c(pal.ink)))
                                .on_click(move |_, window, cx| {
                                    create_cb.emit(Action::ShowSettings, window, cx)
                                })
                                .child(UiIcon::muted("user", 13.))
                                .child("Sign in to sync teams…")
                                .into_any_element()
                        })
                        .children(invite_items(props.invite.as_ref(), pal, &invite_cb))
                        .child(
                            h_flex()
                                .id("popover-workspace-settings")
                                .h(px(30.))
                                .px(px(9.))
                                .gap(px(8.))
                                .items_center()
                                .rounded(brand::RADIUS_ROW)
                                .cursor_pointer()
                                .text_size(brand::TEXT_12)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(c(pal.ink_2))
                                .hover(|s| s.bg(c(pal.surface_2)).text_color(c(pal.ink)))
                                .on_click(move |_, window, cx| {
                                    settings_cb.emit(Action::ShowSettings, window, cx)
                                })
                                .child(UiIcon::muted("settings", 13.))
                                .child("Workspace settings"),
                        ),
                ),
        )
        .into_any_element()
}

fn sidebar(props: &ShellProps, pal: &Palette, on_action: &UiCallback<Action>) -> AnyElement {
    let nav_items = [
        (
            "Sessions",
            "sessions",
            matches!(props.section, Section::Now | Section::History),
            Action::ShowNow,
            props.needs_you,
        ),
        (
            "Plans",
            "plans",
            props.section == Section::Plans,
            Action::ShowPlans,
            0,
        ),
        (
            "Projects",
            "projects",
            props.section == Section::Files,
            Action::ShowFiles,
            0,
        ),
        (
            "Providers",
            "providers",
            props.section == Section::Tools,
            Action::ShowTools,
            0,
        ),
        (
            "Settings",
            "settings",
            props.section == Section::Settings,
            Action::ShowSettings,
            0,
        ),
    ];
    let team_cb = on_action.clone();
    let add_plus_cb = on_action.clone();
    v_flex()
        .w_full()
        .min_w_0()
        .h_full()
        .bg(c(pal.surface))
        // Workspace / team switcher
        .child(
            h_flex()
                .id("team-switcher")
                .test_support()
                .role(Role::Button)
                .aria_label(SharedString::from(format!(
                    "Workspace: {}",
                    props.active_team_name
                )))
                .mx(px(10.))
                .mt(px(10.))
                .mb(px(6.))
                .px(px(8.))
                .py(px(7.))
                .gap(px(9.))
                .items_center()
                .rounded(brand::RADIUS_ROW)
                .cursor_pointer()
                .when(props.team_menu_open, |el| el.bg(c(pal.surface_2)))
                .hover(|s| s.bg(c(pal.surface_2)))
                .on_click(move |_, window, cx| team_cb.emit(Action::ToggleTeamMenu, window, cx))
                .child(
                    div()
                        .size(px(24.))
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .rounded(brand::RADIUS_CONTROL)
                        .bg(brand::avatar_well(pal.dark))
                        .child(Logo::new(14.)),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .text_size(brand::TEXT_13)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c(pal.ink))
                                .truncate()
                                .child(props.active_team_name.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(c(pal.ink_3))
                                .truncate()
                                .child(props.active_team_sub.clone()),
                        ),
                )
                .child(UiIcon::muted("chevrons-up-down", 13.)),
        )
        // Primary navigation
        .child(
            v_flex()
                .px(px(10.))
                .gap(px(2.))
                .children(nav_items.into_iter().map(|(label, icon, selected, action, count)| {
                    let cb = on_action.clone();
                    let spoken: SharedString = if count > 0 {
                        format!("{label}, {count} need you").into()
                    } else {
                        label.into()
                    };
                    h_flex()
                        .id(SharedString::from(format!("nav-{label}")))
                        .test_support()
                        .role(Role::Tab)
                        .aria_label(spoken)
                        .h(px(31.))
                        .px(px(9.))
                        .gap(px(9.))
                        .items_center()
                        .rounded(brand::RADIUS_ROW)
                        .cursor_pointer()
                        .when(selected, |el| el.bg(c(pal.surface_2)))
                        .text_color(if selected { c(pal.ink) } else { c(pal.ink_2) })
                        .font_weight(if selected {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .hover(|s| s.bg(c(pal.surface_2)).text_color(c(pal.ink)))
                        .on_click(move |_, window, cx| cb.emit(action.clone(), window, cx))
                        .child(if selected {
                            UiIcon::new(icon, 15.)
                        } else {
                            UiIcon::muted(icon, 15.)
                        })
                        .child(div().flex_1().child(label))
                        .when(count > 0, |el| {
                            let s = pal.signal(Tone::Warn);
                            el.child(
                                div()
                                    .px(px(6.))
                                    .py(px(1.))
                                    .rounded_full()
                                    .bg(c(s.wash))
                                    .text_color(c(s.text))
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(count.to_string()),
                            )
                        })
                })),
        )
        .child(
            h_flex()
                .flex_none()
                .px(px(18.))
                .pt_4()
                .pb_1()
                .gap(px(6.))
                .items_center()
                .child(sidebar_toggle(
                    "Projects",
                    props.sidebar_projects_collapsed,
                    props.sidebar_projects_collapsed.then_some(props.projects.len()),
                    Action::ToggleSidebarProjects,
                    pal,
                    on_action,
                ))
                .child(
                    div()
                        .id("sidebar-projects-plus")
                        .size(px(20.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(brand::RADIUS_CONTROL)
                        .cursor_pointer()
                        .hover(|s| s.bg(c(pal.surface_2)))
                        .on_click(move |_, window, cx| {
                            add_plus_cb.emit(Action::OpenNewProject, window, cx)
                        })
                        .child(UiIcon::muted("plus", 12.)),
                ),
        )
        .child(if props.sidebar_projects_collapsed {
            div().flex_1().into_any_element()
        } else {
            sidebar_projects(props, pal, on_action)
        })
        .child(agents_now(&props.agents, props.agents_now_collapsed, pal, on_action))
        .into_any_element()
}

fn sidebar_toggle(
    title: &'static str,
    collapsed: bool,
    count: Option<usize>,
    action: Action,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let cb = on_action.clone();
    let verb = if collapsed { "Expand" } else { "Collapse" };
    let label = format!("{verb} {title}");
    h_flex()
        .id(title)
        .test_support()
        .role(Role::Button)
        .aria_label(SharedString::from(match count {
            Some(n) => format!("{label}, {n}"),
            None => label,
        }))
        .flex_1()
        .h(px(20.))
        .items_center()
        .gap(px(5.))
        .cursor_pointer()
        .text_size(px(11.))
        .text_color(c(pal.ink_3))
        .hover(|s| s.text_color(c(pal.ink)))
        .on_click(move |_, window, cx| cb.emit(action.clone(), window, cx))
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child(title.to_uppercase()),
        )
        .child(UiIcon::muted(
            if collapsed {
                "chevron-right"
            } else {
                "chevron-down"
            },
            12.,
        ))
        .when_some(count, |el, n| el.child(div().flex_1()).child(n.to_string()))
        .into_any_element()
}

fn sidebar_projects(
    props: &ShellProps,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    div()
        .id("sidebar-projects")
        .test_support()
        .role(Role::Group)
        .aria_label("Sidebar projects")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .px(px(10.))
        .child(
            v_flex()
                .gap(px(2.))
                .when(props.projects.is_empty(), |el| {
                    el.child(
                        div()
                            .px(px(9.))
                            .py_1()
                            .text_size(brand::TEXT_12)
                            .text_color(c(pal.ink_3))
                            .child("No projects yet"),
                    )
                })
                .children(props.projects.iter().map(|p| {
                    let cb = on_action.clone();
                    let pid = p.id.clone();
                    let warn = pal.signal(Tone::Warn);
                    let ok = pal.signal(Tone::Ok);
                    let repo_label = match p.repo_count {
                        0 => String::new(),
                        1 => "1 repo".into(),
                        n => format!("{n} repos"),
                    };
                    h_flex()
                        .id(SharedString::from(format!("side-proj-{}", p.id)))
                        .h(px(30.))
                        .px(px(9.))
                        .gap(px(8.))
                        .items_center()
                        .rounded(brand::RADIUS_ROW)
                        .cursor_pointer()
                        .when(p.open, |el| el.bg(c(pal.surface_2)))
                        .text_size(brand::TEXT_12)
                        .text_color(if p.open { c(pal.ink) } else { c(pal.ink_2) })
                        .font_weight(if p.open {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .hover(|s| s.bg(c(pal.surface_2)).text_color(c(pal.ink)))
                        .on_click(move |_, window, cx| {
                            cb.emit(Action::OpenProject(pid.clone()), window, cx)
                        })
                        .child(ProjectBadge::new(p.name.clone(), 18.))
                        .child(div().flex_1().min_w_0().truncate().child(p.name.clone()))
                        .when(!repo_label.is_empty(), |el| {
                            el.child(
                                div()
                                    .flex_none()
                                    .text_size(px(11.))
                                    .text_color(c(pal.ink_3))
                                    .child(repo_label),
                            )
                        })
                        .when(p.needs_you, |el| {
                            el.child(div().size(px(6.)).rounded_full().bg(c(warn.mark)))
                        })
                        .when(!p.needs_you && p.working, |el| {
                            el.child(div().size(px(6.)).rounded_full().bg(c(ok.mark)))
                        })
                })),
        )
        .into_any_element()
}

/// A dot in a status colour.
fn dot(tone: Tone, size: f32, pal: &Palette) -> gpui_kit::Div {
    div()
        .flex_none()
        .size(px(size))
        .rounded_full()
        .bg(c(pal.signal(tone).mark))
}

/// A person's round badge with their initial.
pub fn person_badge(
    initial: &str,
    name: &str,
    mine: bool,
    size: f32,
    pal: &Palette,
) -> gpui_kit::Div {
    let (bg, fg) = brand::person_badge_colors(name, mine, pal);
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(size))
        .rounded_full()
        .bg(c(bg))
        .text_color(c(fg))
        .text_size(px((size * 0.6).round()))
        .font_weight(FontWeight::SEMIBOLD)
        .child(initial.to_owned())
}

/// "Agents now", pinned at the bottom of the left panel: every live session with its dot, by
/// person in a team; a person's name filters Sessions to them.
fn agents_now(
    a: &AgentsNowProps,
    collapsed: bool,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let total: u32 = a.people.iter().map(|p| p.count).sum();
    let panel = v_flex()
        .id("agents-now")
        .test_support()
        .role(Role::Group)
        .aria_label(SharedString::from(format!("Agents now, {total}")))
        .flex_none()
        .max_h(px(300.))
        .border_t_1()
        .border_color(c(pal.line))
        .child(
            h_flex()
                .px(px(18.))
                .pt_3()
                .pb(if collapsed { px(12.) } else { px(4.) })
                .child(sidebar_toggle(
                    "Agents Now",
                    collapsed,
                    (collapsed || (!a.by_person && total > 0)).then_some(total as usize),
                    Action::ToggleAgentsNow,
                    pal,
                    on_action,
                )),
        );
    if collapsed {
        return panel.into_any_element();
    }
    panel
        .child(
            div()
                .id("agents-now-list")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px(px(10.))
                .child(
                    v_flex()
                        .gap(px(1.))
                        .when(total == 0, |el| {
                            el.child(
                                div()
                                    .px(px(9.))
                                    .py_1()
                                    .text_size(brand::TEXT_12)
                                    .text_color(c(pal.ink_3))
                                    .child("No agent is working"),
                            )
                        })
                        .children(a.people.iter().map(|p| {
                            let toggle = if p.on {
                                Action::FilterPerson(None)
                            } else {
                                Action::FilterPerson(Some(p.whose.clone()))
                            };
                            let cb = on_action.clone();
                            v_flex()
                                .when(a.by_person, |el| {
                                    el.child(
                                        h_flex()
                                            .id(SharedString::from(format!(
                                                "agents-person-{}",
                                                p.name
                                            )))
                                            .test_support()
                                            .role(Role::Button)
                                            .aria_label(SharedString::from(format!(
                                                "{}, {} sessions{}",
                                                p.name,
                                                p.count,
                                                if p.on { ", shown alone" } else { "" }
                                            )))
                                            .h(px(26.))
                                            .mt(px(4.))
                                            .px(px(9.))
                                            .gap(px(8.))
                                            .items_center()
                                            .rounded(brand::RADIUS_ROW)
                                            .cursor_pointer()
                                            .when(p.on, |el| el.bg(c(pal.surface_2)))
                                            .hover(|s| s.bg(c(pal.surface_2)))
                                            .on_click(move |_, window, cx| {
                                                cb.emit(toggle.clone(), window, cx)
                                            })
                                            .child(person_badge(
                                                &p.initial, &p.name, p.mine, 16., pal,
                                            ))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_size(brand::TEXT_12)
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(c(pal.ink))
                                                    .child(p.name.clone()),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(11.))
                                                    .text_color(c(pal.ink_3))
                                                    .child(p.count.to_string()),
                                            ),
                                    )
                                })
                                .children(p.lines.iter().map(|l| {
                                    let cb = on_action.clone();
                                    let id = l.session.clone();
                                    h_flex()
                                        .id(SharedString::from(format!(
                                            "agents-line-{}",
                                            l.session
                                        )))
                                        .test_support()
                                        .role(Role::Button)
                                        .aria_label(SharedString::from(format!(
                                            "{}, {}",
                                            l.title, l.meta
                                        )))
                                        .px(px(9.))
                                        .py(px(3.))
                                        .gap(px(8.))
                                        .items_start()
                                        .rounded(brand::RADIUS_ROW)
                                        .cursor_pointer()
                                        .hover(|s| s.bg(c(pal.surface_2)))
                                        .on_click(move |_, window, cx| {
                                            cb.emit(Action::OpenWork(id.clone()), window, cx)
                                        })
                                        .child(div().pt(px(5.)).child(dot(l.tone, 6., pal)))
                                        .child(
                                            v_flex()
                                                .flex_1()
                                                .min_w_0()
                                                .child(
                                                    div()
                                                        .truncate()
                                                        .text_size(brand::TEXT_12)
                                                        .text_color(c(pal.ink))
                                                        .child(l.title.clone()),
                                                )
                                                .child(
                                                    div()
                                                        .truncate()
                                                        .text_size(px(11.))
                                                        .text_color(c(pal.ink_3))
                                                        .child(l.meta.clone()),
                                                ),
                                        )
                                }))
                        })),
                ),
        )
        .child(
            h_flex()
                .flex_wrap()
                .px(px(18.))
                .pt_2()
                .pb_3()
                .gap_x(px(10.))
                .gap_y(px(3.))
                .children(a.legend.iter().map(|(word, tone)| {
                    h_flex()
                        .gap(px(4.))
                        .items_center()
                        .child(dot(*tone, 6., pal))
                        .child(
                            div()
                                .text_size(px(10.))
                                .text_color(c(pal.ink_3))
                                .child(word.clone()),
                        )
                })),
        )
        .into_any_element()
}

fn status_bar(props: &ShellProps, pal: &Palette, on_action: &UiCallback<Action>) -> AnyElement {
    let core_dot = c(if props.core_running { pal.ok } else { pal.warn });
    let files_sig = pal.signal(props.files_tone);
    let files_cb = on_action.clone();
    let acct_cb = on_action.clone();
    let acct_label = props
        .person_name
        .as_deref()
        .map_or_else(|| "Local only".to_owned(), |n| format!("@{n}"));
    h_flex()
        .h(px(28.))
        .px_3()
        .gap_2()
        .items_center()
        .bg(c(pal.surface))
        .border_t_1()
        .border_color(c(pal.line))
        .text_size(px(11.))
        .text_color(c(pal.ink_2))
        // Left: Core status + clickable 4 provider icons
        .child(
            h_flex()
                .gap(px(6.))
                .items_center()
                .child(div().size(px(7.)).rounded_full().bg(core_dot))
                .child(props.core_status.clone()),
        )
        .when(!props.providers.is_empty(), |el| {
            el.child(div().w(px(1.)).h(px(12.)).bg(c(pal.line)))
                .child(
                    h_flex()
                        .gap(px(4.))
                        .items_center()
                        .children(props.providers.iter().map(|p| {
                            let cb = on_action.clone();
                            let tip = if p.connected {
                                format!("Status bar: {} (Connected)", p.name)
                            } else {
                                format!("Status bar: {} (Not connected)", p.name)
                            };
                            h_flex()
                                .id(SharedString::from(format!("status-prov-{}", p.word)))
                                .test_support()
                                .role(Role::Button)
                                .aria_label(SharedString::from(tip))
                                .size(px(22.))
                                .items_center()
                                .justify_center()
                                .rounded(brand::RADIUS_CONTROL)
                                .cursor_pointer()
                                .when(!p.connected, |el| el.opacity(0.35))
                                .hover(|s| s.bg(c(pal.surface_2)).opacity(1.0))
                                .on_click(move |_, window, cx| {
                                    cb.emit(Action::ShowTools, window, cx)
                                })
                                .child(ProviderIcon::muted(p.word.clone(), 13., !p.connected))
                        })),
                )
        })
        .child(div().flex_1())
        // Right: Files sync status + Account
        .child(
            h_flex()
                .id("status-files")
                .px_2()
                .h(px(20.))
                .gap(px(5.))
                .items_center()
                .rounded(brand::RADIUS_CONTROL)
                .cursor_pointer()
                .hover(|s| s.bg(c(pal.surface_2)))
                .on_click(move |_, window, cx| files_cb.emit(Action::ShowFiles, window, cx))
                .child(div().size(px(6.)).rounded_full().bg(c(files_sig.mark)))
                .child(props.files_status.clone()),
        )
        .child(div().w(px(1.)).h(px(12.)).bg(c(pal.line)))
        .child(
            h_flex()
                .id("status-account")
                .px_2()
                .h(px(20.))
                .items_center()
                .rounded(brand::RADIUS_CONTROL)
                .cursor_pointer()
                .hover(|s| s.bg(c(pal.surface_2)).text_color(c(pal.ink)))
                .on_click(move |_, window, cx| acct_cb.emit(Action::ShowSettings, window, cx))
                .child(acct_label),
        )
        .into_any_element()
}

#[hot_ui::hot_ui]
pub fn render_shell(
    props: &ShellProps,
    pal: &Palette,
    slots: &mut UiSlots,
    on_action: UiCallback<Action>,
    _window: &mut Window,
    _cx: &mut App,
) -> AnyElement {
    let screen = slots.try_take("screen").unwrap_or_else(parts::nothing);
    let main_pane = v_flex()
        .flex_1()
        .min_w_0()
        .h_full()
        .when_some(props.banner.clone(), |el, text| {
            el.child(
                div()
                    .px_4()
                    .pt_3()
                    .child(parts::banner("connection", &text, Tone::Wait, pal)),
            )
        })
        .child(div().flex_1().min_h_0().child(screen));

    let body: AnyElement = if props.show_tabs {
        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(
                h_resizable("shell-split")
                    .child(
                        resizable_panel()
                            .size(px(228.))
                            .size_range(px(164.)..px(360.))
                            .fixed()
                            .child(sidebar(props, pal, &on_action)),
                    )
                    .child(
                        resizable_panel()
                            .size_range(px(420.)..Pixels::MAX)
                            .child(main_pane),
                    ),
            )
            .into_any_element()
    } else {
        v_flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(
                h_flex()
                    .h(px(44.))
                    .px_4()
                    .gap_2()
                    .items_center()
                    .bg(c(pal.surface))
                    .border_b_1()
                    .border_color(c(pal.line))
                    .child(Logo::new(18.))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(pal.ink))
                            .child(props.product.clone()),
                    ),
            )
            .child(main_pane)
            .into_any_element()
    };

    v_flex()
        .relative()
        .size_full()
        .bg(c(pal.ground))
        .text_color(c(pal.ink))
        .font_family(brand::SANS)
        .text_size(brand::TEXT_13)
        .child(body)
        .child(status_bar(props, pal, &on_action))
        .when_some(slots.try_take("fullscreen-file"), |el, fs| el.child(fs))
        .when(props.show_tabs && props.team_menu_open, |el| {
            el.child(team_popover(props, pal, &on_action))
        })
        .when_some(props.add_repo.as_ref(), |el, m| {
            el.child(add_repo_modal(m, pal, slots, &on_action))
        })
        .when_some(props.create_team.as_ref(), |el, m| {
            el.child(create_team_modal(m, pal, slots, &on_action))
        })
        .when_some(props.new_file.as_ref(), |el, m| {
            el.child(new_file_modal(m, pal, slots, &on_action))
        })
        .when_some(props.new_plan.as_ref(), |el, m| {
            el.child(new_plan_modal(m, pal, slots, &on_action))
        })
        .when_some(props.new_project.as_ref(), |el, m| {
            el.child(new_project_modal(m, pal, slots, &on_action))
        })
        .when_some(props.move_list.as_ref(), |el, m| {
            el.child(move_list_modal(m, pal, &on_action))
        })
        .into_any_element()
}
