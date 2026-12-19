//! General, Account & Teams, and Repositories. Each repository has a disclosure
//! for its rules and cloud agent access.

use desktop_model::app::{SettingsTab, ThemeChoice};
use desktop_model::moves::{NEW_REPOSITORIES_HEADING, NewRepositoriesProps};
use desktop_model::props::{Action, SettingsProps, SettingsRepoDetailProps, SettingsRepoItemProps};
use desktop_model::style::Tone;

use gpui_kit::component::{
    Disableable as _, Sizable as _,
    button::Button,
    h_flex,
    menu::{DropdownMenu, PopupMenuItem},
    switch::Switch,
    v_flex,
};
use gpui_kit::{
    AnyElement, App, FontWeight, IntoElement, ParentElement as _, Role, SharedString, Styled as _,
    TestSupportExt as _, Window, div, prelude::*, px,
};

use crate::brand::{self, Palette, color as c};
use crate::hot_bridge::{UiCallback, UiSlots};
use crate::widgets::{ProjectBadge, UiIcon};
use crate::{account, parts};

/// Where new repositories go: the two places (the words of `rules::settings::NewRepositories`,
/// under `NEW_REPOSITORIES_HEADING`), and why the last change didn't happen.
pub(crate) fn new_repositories(
    id: &str,
    n: &NewRepositoriesProps,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    v_flex()
        .id(SharedString::from(id.to_owned()))
        .test_support()
        .role(Role::RadioGroup)
        .aria_label(NEW_REPOSITORIES_HEADING)
        .gap_2()
        .child(
            h_flex().child(parts::segments(pal).children(n.choices.iter().map(|ch| {
                let cb = on_action.clone();
                let word = ch.word.clone();
                parts::segment(
                    SharedString::from(format!("{id}-{word}")),
                    ch.label.clone(),
                    ch.selected,
                    pal,
                )
                .role(Role::RadioButton)
                .accessibility_label(ch.label.clone())
                .disabled(!n.enabled)
                .on_click(move |_, w, cx| cb.emit(Action::SetNewRepositories(word.clone()), w, cx))
            }))),
        )
        .when_some(n.failed.clone(), |el, why| {
            el.child(parts::banner(
                &format!("{id}-failed"),
                &why,
                Tone::Stop,
                pal,
            ))
        })
        .into_any_element()
}

/// "Moving to Acme": a quiet line with the dot of something on its way.
pub(crate) fn moving_line(id: &str, line: &str, pal: &Palette) -> AnyElement {
    let wait = pal.signal(Tone::Wait);
    h_flex()
        .id(SharedString::from(id.to_owned()))
        .test_support()
        .role(Role::Status)
        .aria_label(SharedString::from(line.to_owned()))
        .gap(px(6.))
        .items_center()
        .child(div().size(px(7.)).rounded_full().bg(c(wait.mark)))
        .child(
            div()
                .text_size(brand::TEXT_12)
                .text_color(c(wait.text))
                .child(line.to_owned()),
        )
        .into_any_element()
}

fn section_card(title: &str, pal: &Palette, body: AnyElement) -> AnyElement {
    v_flex()
        .gap_2()
        .child(parts::title(title.to_owned(), pal))
        .child(
            v_flex()
                .px_4()
                .py_3()
                .rounded(brand::RADIUS_PANEL)
                .bg(c(pal.surface))
                .border_1()
                .border_color(c(pal.line))
                .child(body),
        )
        .into_any_element()
}

fn row() -> gpui_kit::Div {
    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .flex_wrap()
        .gap_2()
}

fn rule(pal: &Palette) -> gpui_kit::Div {
    div().w_full().h(px(1.)).bg(c(pal.line))
}

fn menu(
    id: String,
    label: &str,
    items: Vec<(String, Action)>,
    enabled: bool,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let cb = on_action.clone();
    let trigger = Button::new(SharedString::from(id))
        .outline()
        .small()
        .h(px(28.))
        .px_3()
        .rounded(brand::RADIUS_CONTROL)
        .label(label.to_owned())
        .dropdown_caret(true);
    if !enabled {
        return trigger.disabled(true).into_any_element();
    }
    trigger
        .dropdown_menu(move |menu, _, _| {
            items
                .iter()
                .fold(menu.scrollable(true), |menu, (label, action)| {
                    let cb = cb.clone();
                    let action = action.clone();
                    menu.item(
                        PopupMenuItem::new(label.clone())
                            .on_click(move |_, window, cx| cb.emit(action.clone(), window, cx)),
                    )
                })
        })
        .into_any_element()
}

fn general_tab(props: &SettingsProps, pal: &Palette, on_action: &UiCallback<Action>) -> AnyElement {
    let theme_btn = |label: &'static str, choice: ThemeChoice| {
        let cb = on_action.clone();
        parts::segment(
            SharedString::from(format!("theme-{label}")),
            label,
            props.theme == choice,
            pal,
        )
        .on_click(move |_, window, cx| cb.emit(Action::SetTheme(choice), window, cx))
    };
    let providers = [
        ("ask", "Ask each time"),
        ("claude-code", "Claude Code"),
        ("antigravity", "Antigravity"),
        ("codex", "Codex"),
        ("cursor", "Grok Build"),
    ];
    let selected = providers
        .iter()
        .find(|(word, _)| *word == props.continue_with)
        .map_or("Ask each time", |(_, label)| *label);
    let preferences = v_flex()
        .gap_3()
        .child(
            row().child(parts::body("Theme", pal)).child(
                parts::segments(pal)
                    .child(theme_btn("System", ThemeChoice::System))
                    .child(theme_btn("Light", ThemeChoice::Light))
                    .child(theme_btn("Dark", ThemeChoice::Dark)),
            ),
        )
        .child(rule(pal))
        .child(
            row()
                .when(props.login.button.is_some(), |el| {
                    el.child(parts::body("Start at login", pal))
                })
                .child(if props.login.button.is_some() {
                    let cb = on_action.clone();
                    Switch::new("start-at-login")
                        .small()
                        .accessibility_label("Start at login")
                        .checked(!props.login.turn_on)
                        .on_change(move |on, w, cx| cb.emit(Action::SetStartAtLogin(*on), w, cx))
                        .into_any_element()
                } else {
                    parts::quiet(props.login.line.clone(), pal).into_any_element()
                }),
        )
        .when_some(props.login.failed.clone(), |el, why| {
            el.child(parts::banner(
                "start-at-login-failed",
                &why,
                Tone::Stop,
                pal,
            ))
        })
        .child(rule(pal))
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .when(props.notifications_off, |el| {
                    el.child(
                        div()
                            .size(px(7.))
                            .flex_none()
                            .rounded_full()
                            .bg(c(pal.warn)),
                    )
                })
                .child(
                    parts::quiet(props.notifications.clone(), pal)
                        .id("notifications")
                        .test_support()
                        .role(Role::Status)
                        .aria_label(props.notifications.clone()),
                ),
        )
        .when_some(props.tray_line.clone(), |el, line| {
            el.child(parts::banner("tray", &line, Tone::Wait, pal))
        })
        .into_any_element();
    let defaults = v_flex()
        .gap_3()
        .child(
            row()
                .child(parts::body("Continue sessions in", pal))
                .child(menu(
                    "continue-with".into(),
                    selected,
                    providers
                        .into_iter()
                        .map(|(word, label)| (label.into(), Action::SetContinueWith(word.into())))
                        .collect(),
                    props.may_write && !props.continue_with_busy,
                    on_action,
                )),
        )
        .when_some(props.continue_with_error.clone(), |el, err| {
            el.child(parts::banner("continue-with-error", &err, Tone::Stop, pal))
        })
        .when_some(props.new_repositories.as_ref(), |el, n| {
            el.child(rule(pal)).child(
                row()
                    .child(parts::body(NEW_REPOSITORIES_HEADING, pal))
                    .child(new_repositories(
                        "settings-new-repositories",
                        n,
                        pal,
                        on_action,
                    )),
            )
        })
        .when_some(props.fetch_up_to.as_ref(), |el, f| {
            el.child(rule(pal)).child(fetch_up_to(f, pal, on_action))
        })
        .into_any_element();
    let updates = v_flex()
        .gap_2()
        .child(
            row()
                .child(parts::body(props.update.line.clone(), pal))
                .when_some(props.update.button.clone(), |el, label| {
                    el.child(
                        if props.update.update_now {
                            parts::primary("update", label, Action::Update, on_action)
                        } else {
                            parts::plain("update", label, Action::CheckForUpdates, on_action)
                        }
                        .h(px(28.))
                        .px_3(),
                    )
                }),
        )
        .when_some(props.update.failed.clone(), |el, why| {
            el.child(parts::banner("update-failed", &why, Tone::Stop, pal))
        })
        .when_some(props.update.note.clone(), |el, why| {
            el.child(parts::quiet(why, pal))
        })
        .into_any_element();
    v_flex()
        .gap_5()
        .child(section_card("App preferences", pal, preferences))
        .child(section_card("Workspace defaults", pal, defaults))
        .when_some(props.share_counts, |el, on| {
            let privacy = pilot_privacy(on, pal, on_action);
            el.child(section_card("Pilot privacy", pal, privacy))
        })
        .child(section_card("Updates", pal, updates))
        .into_any_element()
}

fn pilot_privacy(on: bool, pal: &Palette, on_action: &UiCallback<Action>) -> AnyElement {
    let cb = on_action.clone();
    let note = "Sends weekly totals when they change, with a random pilot ID. No code, conversations or names.";
    v_flex()
        .gap_2()
        .child(
            row()
                .child(parts::body("Share counts with rondun's owner", pal))
                .child(
                    Switch::new("share-counts")
                        .small()
                        .accessibility_label("Share counts with rondun's owner")
                        .checked(on)
                        .on_change(move |value, w, cx| {
                            cb.emit(Action::SetShareCounts(*value), w, cx)
                        }),
                ),
        )
        .child(parts::quiet(note, pal))
        .child(
            h_flex().child(
                parts::plain(
                    "report-to-owner",
                    "Report unexpected sharing",
                    Action::ReportToOwner,
                    on_action,
                )
                .h(px(28.))
                .px_3(),
            ),
        )
        .into_any_element()
}

fn account_tab(props: &SettingsProps, pal: &Palette, on_action: &UiCallback<Action>) -> AnyElement {
    let account = account::account_part(&props.account, pal, on_action);
    if props.account.person_name.is_none() {
        return account;
    }
    let teams = v_flex()
        .gap_2()
        .children(props.account.teams.iter().enumerate().map(|(i, t)| {
            h_flex()
                .id(("settings-team", i))
                .gap_2()
                .items_center()
                .py_1()
                .when(i > 0, |r| r.pt_3().border_t_1().border_color(c(pal.line)))
                .child(UiIcon::muted(
                    if t.is_personal { "user" } else { "team" },
                    15.,
                ))
                .child(
                    parts::body(t.name.clone(), pal)
                        .flex_1()
                        .min_w_0()
                        .truncate(),
                )
                .child(parts::quiet(
                    if t.is_personal {
                        "Personal".to_owned()
                    } else {
                        t.role.clone()
                    },
                    pal,
                ))
                .when_some(t.github_url.clone(), |r, url| {
                    r.child(
                        parts::plain(
                            SharedString::from(format!("team-github-{}", t.id)),
                            "GitHub ↗",
                            Action::OpenUrl(url),
                            on_action,
                        )
                        .h(px(28.))
                        .px_3(),
                    )
                })
        }))
        .child(rule(pal))
        .child(
            row()
                .child(
                    parts::primary(
                        "settings-create-team",
                        "Create team",
                        Action::OpenCreateTeam,
                        on_action,
                    )
                    .h(px(28.))
                    .px_3(),
                )
                .when_some(props.web_url.clone(), |el, url| {
                    el.child(
                        parts::ghost(
                            "settings-open-web",
                            "Web dashboard ↗",
                            Action::OpenUrl(url),
                            on_action,
                        )
                        .h(px(28.))
                        .px_3(),
                    )
                }),
        );
    v_flex()
        .gap_5()
        .child(account)
        .child(section_card(
            "Workspaces & teams",
            pal,
            teams.into_any_element(),
        ))
        .into_any_element()
}

fn advanced_settings(
    repo: &SettingsRepoItemProps,
    detail: &SettingsRepoDetailProps,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let rules = if detail.loading {
        parts::loading_rows(3, pal)
    } else if let Some(error) = &detail.failed {
        parts::banner("policy-error", error, Tone::Stop, pal)
    } else {
        let rows = [
            ("Checkpoint storage", &detail.checkpoint_storage),
            ("Keep checkpoints for", &detail.checkpoint_retention),
            ("When sessions edit the same file", &detail.overlap_rule),
            ("Active lease", &detail.active_lease),
            ("Idle lease", &detail.idle_lease),
        ];
        v_flex()
            .gap_2()
            .children(rows.into_iter().map(|(label, value)| {
                row()
                    .child(parts::quiet(label, pal))
                    .child(parts::body(value.clone(), pal))
            }))
            .into_any_element()
    };

    let access = if repo.is_local_only {
        "Share this repository with a team to give cloud agents access.".to_owned()
    } else if repo.cloud_agents.is_empty() {
        "Cloud keys let remote agents read and write shared project files.".to_owned()
    } else {
        format!("Cloud hooks detected for {}", repo.cloud_agents.join(", "))
    };
    let account_link = !repo.is_local_only && repo.cloud_keys_url.is_none();
    v_flex()
        .gap_3()
        .px_3()
        .py_3()
        .rounded(brand::RADIUS_ROW)
        .bg(c(pal.ground))
        .child(
            row()
                .child(parts::body("Repository rules", pal).font_weight(FontWeight::SEMIBOLD))
                .when_some(repo.cloud_keys_url.clone(), |el, url| {
                    el.child(
                        parts::plain(
                            "edit-policy-web",
                            "Edit rules ↗",
                            Action::OpenUrl(url),
                            on_action,
                        )
                        .h(px(28.))
                        .px_3(),
                    )
                }),
        )
        .child(rules)
        .child(rule(pal))
        .child(
            row()
                .child(parts::body("Cloud agent access", pal).font_weight(FontWeight::SEMIBOLD))
                .when_some(repo.cloud_keys_url.clone(), |el, url| {
                    el.child(
                        parts::plain(
                            "manage-cloud-keys-web",
                            "Manage keys ↗",
                            Action::OpenUrl(url),
                            on_action,
                        )
                        .h(px(28.))
                        .px_3(),
                    )
                })
                .when(account_link, |el| {
                    el.child(
                        parts::plain(
                            "keys-account",
                            "Account & Teams",
                            Action::SetSettingsTab(SettingsTab::Account),
                            on_action,
                        )
                        .h(px(28.))
                        .px_3(),
                    )
                }),
        )
        .child(parts::quiet(access, pal))
        .into_any_element()
}

fn repositories_tab(
    props: &SettingsProps,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let actions = h_flex()
        .gap_2()
        .flex_wrap()
        .when_some(props.move_button.clone(), |el, label| {
            el.child(
                parts::plain(
                    "settings-move-to-team",
                    label,
                    Action::OpenMoveList,
                    on_action,
                )
                .h(px(28.))
                .px_3(),
            )
        })
        .child(
            parts::primary(
                "settings-track-folder",
                "Track folder…",
                Action::OpenAddRepo,
                on_action,
            )
            .h(px(28.))
            .px_3(),
        );
    v_flex()
        .gap_3()
        .child(
            row()
                .child(parts::title("Tracked folders", pal))
                .child(actions),
        )
        .when_some(props.repo_manage_error.clone(), |el, err| {
            el.child(parts::banner("settings-repo-error", &err, Tone::Stop, pal))
        })
        .when(props.repos.is_empty(), |el| {
            el.child(parts::quiet(
                "Track a folder or start a session to add your first repository.",
                pal,
            ))
        })
        .children(props.repos.iter().map(|r| {
            let project = row()
                .child(parts::quiet("Project", pal))
                .when_some(r.project_name.clone(), |e, name| {
                    e.child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(ProjectBadge::new(name.clone(), 15.))
                            .child(parts::body(name, pal).truncate())
                            .when(r.can_unlink, |e| {
                                e.child(
                                    parts::plain(
                                        SharedString::from(format!("settings-unlink-{}", r.id)),
                                        "Unlink",
                                        Action::UnlinkRepoProject(r.id.clone()),
                                        on_action,
                                    )
                                    .h(px(28.))
                                    .px_3()
                                    .disabled(!props.may_write),
                                )
                            }),
                    )
                })
                .when(r.project_name.is_none(), |e| {
                    if props.projects.is_empty() {
                        return e.child(parts::body("No project", pal));
                    }
                    let choices = props
                        .projects
                        .iter()
                        .map(|(pid, name)| {
                            (
                                name.clone(),
                                Action::LinkExistingRepo {
                                    repo: r.id.clone(),
                                    from_project: None,
                                    to_project: pid.clone(),
                                },
                            )
                        })
                        .collect();
                    e.child(menu(
                        format!("settings-link-{}", r.id),
                        "Link project",
                        choices,
                        props.may_write,
                        on_action,
                    ))
                });
            let sharing = row()
                .child(parts::quiet("Sharing", pal))
                .when_some(r.team_name.clone(), |e, name| {
                    e.child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(parts::body(name, pal))
                            .child(
                                parts::plain(
                                    SharedString::from(format!("settings-leave-{}", r.id)),
                                    "Keep local only",
                                    Action::LeaveRepoTeam(r.id.clone()),
                                    on_action,
                                )
                                .h(px(28.))
                                .px_3()
                                .disabled(!props.may_write),
                            ),
                    )
                })
                .when(r.is_local_only, |e| {
                    e.child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(parts::body("Local only", pal))
                            .when(!props.available_teams.is_empty(), |e| {
                                let choices = props
                                    .available_teams
                                    .iter()
                                    .map(|(tid, name)| {
                                        (
                                            format!("Share with {name}"),
                                            Action::JoinRepoTeam {
                                                repo: r.id.clone(),
                                                team: tid.clone(),
                                            },
                                        )
                                    })
                                    .collect();
                                e.child(menu(
                                    format!("settings-join-{}", r.id),
                                    "Share with",
                                    choices,
                                    props.may_write,
                                    on_action,
                                ))
                            }),
                    )
                });
            let detail = props.selected_repo.as_ref().filter(|d| d.id == r.id);
            let expanded = detail.is_some();
            let disclosure = parts::ghost(
                SharedString::from(format!("settings-advanced-{}", r.id)),
                "Advanced settings",
                Action::ToggleRepoAdvanced(r.id.clone()),
                on_action,
            )
            .aria_expanded(expanded)
            .accessibility_label(format!("Advanced settings for {}", r.name))
            .h(px(28.))
            .px_2()
            .text_color(c(pal.ink_2))
            .child(UiIcon::muted(
                if expanded {
                    "chevron-down"
                } else {
                    "chevron-right"
                },
                12.,
            ));
            let header = h_flex()
                .gap_2()
                .items_center()
                .child(UiIcon::muted(if r.is_git { "repo" } else { "folder" }, 15.))
                .child(
                    parts::body(r.name.clone(), pal)
                        .font_weight(FontWeight::SEMIBOLD)
                        .truncate(),
                )
                .when_some(r.remote.clone(), |e, remote| {
                    e.child(parts::quiet(remote, pal).truncate())
                })
                .when(r.checkout_count > 1, |e| {
                    e.child(parts::quiet(format!("{} worktrees", r.checkout_count), pal))
                })
                .child(div().flex_1())
                .child(
                    parts::plain(
                        SharedString::from(format!("settings-open-repo-{}", r.id)),
                        "Open folder",
                        Action::OpenPath(r.folder.clone()),
                        on_action,
                    )
                    .h(px(28.))
                    .px_3(),
                );
            v_flex()
                .px_4()
                .py_3()
                .gap_2()
                .rounded(brand::RADIUS_PANEL)
                .bg(c(pal.surface))
                .border_1()
                .border_color(c(pal.line))
                .child(header)
                .child(parts::mono(r.folder.clone(), pal).truncate())
                .child(rule(pal))
                .child(project)
                .child(sharing)
                .when_some(r.moving.clone(), |el, line| {
                    el.child(moving_line(
                        &format!("settings-moving-{}", r.id),
                        &line,
                        pal,
                    ))
                })
                .when_some(r.refused.clone(), |el, why| {
                    el.child(parts::banner(
                        &format!("settings-refused-{}", r.id),
                        &why,
                        Tone::Stop,
                        pal,
                    ))
                })
                .when_some(r.cloud_ended.clone(), |el, why| {
                    el.child(parts::banner(
                        &format!("settings-cloud-ended-{}", r.id),
                        &why,
                        Tone::Warn,
                        pal,
                    ))
                })
                .child(h_flex().child(disclosure))
                .when_some(detail, |el, d| {
                    el.child(advanced_settings(r, d, pal, on_action))
                })
        }))
        .into_any_element()
}

#[hot_ui::hot_ui]
pub fn render_settings(
    props: &SettingsProps,
    pal: &Palette,
    _slots: &mut UiSlots,
    on_action: UiCallback<Action>,
    _window: &mut Window,
    _cx: &mut App,
) -> AnyElement {
    const CONTENT_WIDTH: f32 = 760.;
    let tabs = [
        (SettingsTab::General, "General"),
        (SettingsTab::Account, "Account & Teams"),
        (SettingsTab::Repositories, "Repositories"),
    ];
    let body: AnyElement = match props.tab {
        SettingsTab::General => general_tab(props, pal, &on_action),
        SettingsTab::Account => account_tab(props, pal, &on_action),
        SettingsTab::Repositories => repositories_tab(props, pal, &on_action),
    };
    v_flex()
        .id("settings")
        .size_full()
        .child(
            h_flex()
                .px_5()
                .py_3()
                .justify_center()
                .border_b_1()
                .border_color(c(pal.line))
                .child(
                    h_flex()
                        .w_full()
                        .max_w(px(CONTENT_WIDTH))
                        .gap_3()
                        .items_center()
                        .flex_wrap()
                        .child(parts::title("Settings", pal))
                        .child(h_flex().gap_1().flex_wrap().children(tabs.into_iter().map(
                            |(tab, label)| {
                                let cb = on_action.clone();
                                parts::segment(
                                    SharedString::from(format!("settings-tab-{label}")),
                                    label,
                                    props.tab == tab,
                                    pal,
                                )
                                .role(Role::Tab)
                                .accessibility_label(label)
                                .on_click(move |_, window, cx| {
                                    cb.emit(Action::SetSettingsTab(tab), window, cx)
                                })
                            },
                        ))),
                ),
        )
        .child(
            div()
                .id(SharedString::from(format!(
                    "settings-scroll-{:?}",
                    props.tab
                )))
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p_5()
                .child(
                    h_flex()
                        .justify_center()
                        .child(div().w_full().max_w(px(CONTENT_WIDTH)).child(body)),
                ),
        )
        .into_any_element()
}

fn fetch_up_to(
    f: &desktop_model::media::FetchSettingProps,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    v_flex()
        .gap_1()
        .child(
            row()
                .child(parts::body(f.title.clone(), pal))
                .child(
                    parts::segments(pal).children(f.choices.iter().map(|choice| {
                        let cb = on_action.clone();
                        let bytes = choice.bytes;
                        parts::segment(
                            SharedString::from(format!("fetch-up-to-{bytes}")),
                            choice.label.clone(),
                            choice.selected,
                            pal,
                        )
                        .role(Role::RadioButton)
                        .accessibility_label(SharedString::from(format!(
                            "{} {}",
                            f.title, choice.label
                        )))
                        .disabled(!f.enabled)
                        .when(!choice.selected, |b| {
                            b.on_click(move |_, window, cx| {
                                cb.emit(Action::SetFetchUpTo(bytes), window, cx)
                            })
                        })
                    })),
                ),
        )
        .child(parts::quiet(f.note.clone(), pal))
        .when_some(f.said.clone(), |el, err| {
            el.child(parts::banner("fetch-up-to-said", &err, Tone::Stop, pal))
        })
        .into_any_element()
}
