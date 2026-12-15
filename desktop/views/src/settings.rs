//! Settings: dedicated 2-column settings view with 4 clear tabs:
//! - General (appearance, start at login, notifications, core & updates)
//! - Account & Teams (GitHub sign-in, personal workspace, team list, native + Create team)
//! - Repository Policies (live read-only team policies + local-only summary + Edit in Web)
//! - Cloud Keys (scoped cloud keys overview + Manage in Web)

use desktop_model::app::{SettingsTab, ThemeChoice};
use desktop_model::props::{Action, SettingsProps};
use desktop_model::style::Tone;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, FontWeight, IntoElement, ParentElement as _, Role, SharedString, Styled as _,
    TestSupportExt as _, Window, div, prelude::*, px,
};

use crate::brand::{self, Palette, color as c};
use crate::hot_bridge::{UiCallback, UiSlots};
use crate::widgets::UiIcon;
use crate::{account, parts};

fn section_card(title: &str, pal: &Palette, body: AnyElement) -> AnyElement {
    v_flex()
        .gap_3()
        .p_4()
        .rounded(brand::RADIUS_PANEL)
        .bg(c(pal.surface))
        .child(parts::heading(title.to_owned(), pal))
        .child(body)
        .into_any_element()
}

fn general_tab(props: &SettingsProps, pal: &Palette, on_action: &UiCallback<Action>) -> AnyElement {
    let theme_btn = |label: &'static str, choice: ThemeChoice| {
        let cb = on_action.clone();
        Button::new(SharedString::from(format!("theme-{label}")))
            .ghost()
            .xsmall()
            .label(label)
            .selected(props.theme == choice)
            .on_click(move |_, window, cx| cb.emit(Action::SetTheme(choice), window, cx))
    };

    v_flex()
        .gap_4()
        .max_w(px(620.))
        .child(section_card(
            "Appearance",
            pal,
            h_flex()
                .items_center()
                .justify_between()
                .child(
                    v_flex()
                        .gap(px(2.))
                        .child(parts::body("Theme", pal))
                        .child(parts::quiet("Follow macOS appearance or choose Light / Dark.", pal)),
                )
                .child(
                    h_flex()
                        .p(px(3.))
                        .gap(px(2.))
                        .rounded(brand::RADIUS_ROW)
                        .bg(c(pal.surface_2))
                        .child(theme_btn("System", ThemeChoice::System))
                        .child(theme_btn("Light", ThemeChoice::Light))
                        .child(theme_btn("Dark", ThemeChoice::Dark)),
                )
                .into_any_element(),
        ))
        .child(section_card(
            "Startup & notifications",
            pal,
            v_flex()
                .gap_3()
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(parts::body(props.login.line.clone(), pal))
                        .when_some(props.login.button.clone(), |el, label| {
                            el.child(parts::plain(
                                "start-at-login",
                                label,
                                Action::SetStartAtLogin(props.login.turn_on),
                                on_action,
                            ))
                        }),
                )
                .when_some(props.login.failed.clone(), |el, why| {
                    el.child(parts::banner("start-at-login-failed", &why, Tone::Stop, pal))
                })
                .child(parts::quiet(
                    "Desktop notifications fire once when a session stops at a limit or goes quiet.",
                    pal,
                ))
                .child(parts::quiet(
                    "Local checkpoints and session history are kept for 14 days on this computer.",
                    pal,
                ))
                .into_any_element(),
        ))
        .child(section_card(
            "Core & updates",
            pal,
            v_flex()
                .gap_2()
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(
                            v_flex()
                                .gap(px(2.))
                                .child(parts::body(props.update.line.clone(), pal))
                                .child(parts::quiet(
                                    format!("Local core: {}", props.core_version),
                                    pal,
                                )),
                        )
                        .when_some(props.update.button.clone(), |el, label| {
                            el.child(if props.update.update_now {
                                parts::primary("update", label, Action::Update, on_action)
                            } else {
                                parts::plain("update", label, Action::CheckForUpdates, on_action)
                            })
                        }),
                )
                .when_some(props.update.failed.clone(), |el, why| {
                    el.child(parts::banner("update-failed", &why, Tone::Stop, pal))
                })
                .when_some(props.update.note.clone(), |el, why| {
                    el.child(parts::quiet(why, pal))
                })
                .into_any_element(),
        ))
        .when_some(props.tray_line.clone(), |el, line| {
            el.child(parts::banner("tray", &line, Tone::Wait, pal))
        })
        .into_any_element()
}

fn account_tab(props: &SettingsProps, pal: &Palette, on_action: &UiCallback<Action>) -> AnyElement {
    let signed_in = props.account.person_name.is_some();
    v_flex()
        .gap_4()
        .max_w(px(620.))
        .child(account::account_part(&props.account, pal, on_action))
        .child(section_card(
            "Workspaces & teams",
            pal,
            v_flex()
                .gap_3()
                .child(parts::quiet(
                    "Every account gets a private Personal workspace automatically. Create a team to share project files, plans, and live sessions with teammates.",
                    pal,
                ))
                .when(!props.account.teams.is_empty(), |el| {
                    el.child(
                        v_flex()
                            .rounded(brand::RADIUS_ROW)
                            .bg(c(pal.surface_2))
                            .children(props.account.teams.iter().enumerate().map(|(i, t)| {
                                h_flex()
                                    .id(("settings-team", i))
                                    .px_3()
                                    .py_2()
                                    .gap_2()
                                    .items_center()
                                    .when(i > 0, |r| r.border_t_1().border_color(c(pal.line)))
                                    .child(UiIcon::muted(
                                        if t.is_personal { "user" } else { "team" },
                                        13.,
                                    ))
                                    .child(
                                        div()
                                            .flex_1()
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(t.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .px(px(6.))
                                            .py(px(1.))
                                            .rounded(brand::RADIUS_CONTROL)
                                            .bg(c(pal.surface))
                                            .text_size(px(11.))
                                            .text_color(c(pal.ink_2))
                                            .child(if t.is_personal {
                                                "Personal".to_owned()
                                            } else {
                                                t.role.clone()
                                            }),
                                    )
                                    .when_some(t.github_url.clone(), |r, url| {
                                        r.child(parts::ghost(
                                            SharedString::from(format!("team-github-{}", t.id)),
                                            "GitHub ↗",
                                            Action::OpenUrl(url),
                                            on_action,
                                        ))
                                    })
                            })),
                    )
                })
                .child(
                    h_flex()
                        .gap_2()
                        .when(signed_in, |el| {
                            el.child(parts::primary(
                                "settings-create-team",
                                "+ Create team",
                                Action::OpenCreateTeam,
                                on_action,
                            ))
                        })
                        .when_some(props.web_url.clone(), |el, url| {
                            el.child(parts::plain(
                                "settings-open-web",
                                "Open Web Dashboard ↗",
                                Action::OpenUrl(url),
                                on_action,
                            ))
                        }),
                )
                .into_any_element(),
        ))
        .into_any_element()
}

fn policies_tab(
    props: &SettingsProps,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    if props.repos.is_empty() {
        return v_flex()
            .max_w(px(540.))
            .gap_3()
            .child(parts::body("No tracked repositories yet.", pal))
            .child(parts::quiet(
                "Add a repository or folder to see its checkpoint retention, overlap policy, and lease settings.",
                pal,
            ))
            .child(h_flex().child(parts::primary(
                "policies-add-repo",
                "+ Add repo",
                Action::OpenAddRepo,
                on_action,
            )))
            .into_any_element();
    }

    let detail: AnyElement = match &props.selected_repo {
        Some(d) if d.loading => parts::loading_rows(4, pal),
        Some(d) => {
            let rows = [
                ("Checkpoint storage", d.checkpoint_storage.clone()),
                ("Retention", d.checkpoint_retention.clone()),
                ("File overlap", d.overlap_rule.clone()),
                ("Active lease", d.active_lease.clone()),
                ("Idle lease", d.idle_lease.clone()),
            ];
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_3()
                .p_4()
                .rounded(brand::RADIUS_PANEL)
                .bg(c(pal.surface))
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            v_flex()
                                .min_w_0()
                                .child(parts::title(d.name.clone(), pal))
                                .child(parts::mono(d.folder.clone(), pal).truncate()),
                        )
                        .when_some(d.web_url.clone(), |el, url| {
                            el.child(parts::plain(
                                "edit-policy-web",
                                "Edit in Web ↗",
                                Action::OpenUrl(url),
                                on_action,
                            ))
                        }),
                )
                .when(d.is_local_only, |el| {
                    el.child(parts::quiet(
                        "Local-only repository: uses built-in local defaults. Join a team to share custom policies.",
                        pal,
                    ))
                })
                .when_some(d.failed.clone(), |el, err| {
                    el.child(parts::banner("policy-error", &err, Tone::Stop, pal))
                })
                .child(v_flex().gap_2().children(rows.into_iter().map(|(k, v)| {
                    h_flex()
                        .py_1()
                        .border_t_1()
                        .border_color(c(pal.line))
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(parts::quiet(k, pal))
                        .child(parts::body(v, pal))
                })))
                .into_any_element()
        }
        None => parts::nothing(),
    };

    h_flex()
        .gap_4()
        .items_start()
        .w_full()
        .child(
            v_flex()
                .w(px(210.))
                .flex_none()
                .gap_1()
                .children(props.repos.iter().map(|r| {
                    let cb = on_action.clone();
                    let rid = r.id.clone();
                    v_flex()
                        .id(SharedString::from(format!("policy-repo-{}", r.id)))
                        .px_3()
                        .py_2()
                        .rounded(brand::RADIUS_ROW)
                        .bg(c(if r.selected {
                            pal.surface_2
                        } else {
                            pal.surface
                        }))
                        .cursor_pointer()
                        .hover(|s| s.bg(c(pal.surface_2)))
                        .on_click(move |_, window, cx| {
                            cb.emit(Action::SelectSettingsRepo(rid.clone()), window, cx)
                        })
                        .child(
                            div()
                                .text_size(brand::TEXT_12)
                                .font_weight(FontWeight::MEDIUM)
                                .truncate()
                                .child(r.name.clone()),
                        )
                        .child(parts::quiet(
                            r.team_name.clone().unwrap_or_else(|| "Local only".into()),
                            pal,
                        ))
                })),
        )
        .child(detail)
        .into_any_element()
}

fn cloud_keys_tab(
    props: &SettingsProps,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let team_repos: Vec<_> = props
        .repos
        .iter()
        .filter(|r| !r.is_local_only && r.cloud_keys_url.is_some())
        .collect();
    v_flex()
        .max_w(px(620.))
        .gap_4()
        .child(section_card(
            "Cloud sandbox keys",
            pal,
            v_flex()
                .gap_3()
                .child(parts::body(
                    "Cloud keys let remote coding agents (Claude Code Cloud, Codex Web, CI sandboxes) read and write a repository's shared project files without giving them your full account token.",
                    pal,
                ))
                .child(parts::quiet(
                    "For security, one-time cloud key secrets are created and revoked in the web dashboard.",
                    pal,
                ))
                .when(!team_repos.is_empty(), |el| {
                    el.child(
                        v_flex()
                            .rounded(brand::RADIUS_ROW)
                            .bg(c(pal.surface_2))
                            .children(team_repos.iter().enumerate().map(|(i, r)| {
                                let url = r.cloud_keys_url.clone().unwrap_or_default();
                                let hooks = if r.cloud_agents.is_empty() {
                                    "No local cloud hooks detected".to_owned()
                                } else {
                                    format!("Cloud hooks: {}", r.cloud_agents.join(", "))
                                };
                                h_flex()
                                    .id(SharedString::from(format!("cloud-key-repo-{}", r.id)))
                                    .px_3()
                                    .py_2()
                                    .gap_3()
                                    .items_center()
                                    .when(i > 0, |row| row.border_t_1().border_color(c(pal.line)))
                                    .child(UiIcon::muted("repo", 13.))
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .child(
                                                div()
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(c(pal.ink))
                                                    .truncate()
                                                    .child(r.name.clone()),
                                            )
                                            .child(parts::quiet(
                                                format!(
                                                    "{} · {hooks}",
                                                    r.team_name.as_deref().unwrap_or("Team")
                                                ),
                                                pal,
                                            )),
                                    )
                                    .child(parts::plain(
                                        SharedString::from(format!("open-cloud-keys-{}", r.id)),
                                        "Cloud Keys ↗",
                                        Action::OpenUrl(url),
                                        on_action,
                                    ))
                            })),
                    )
                })
                .when(team_repos.is_empty() && props.web_url.is_some(), |el| {
                    el.child(h_flex().gap_2().children(
                        props.account.teams.iter().filter_map(|t| {
                            t.github_url.clone().map(|url| {
                                parts::plain(
                                    SharedString::from(format!("cloud-github-{}", t.id)),
                                    format!("Connect GitHub ({}) ↗", t.name),
                                    Action::OpenUrl(url),
                                    on_action,
                                )
                            })
                        }),
                    ))
                })
                .when_some(props.web_url.clone(), |el, url| {
                    el.child(h_flex().child(parts::ghost(
                        "manage-cloud-keys-web",
                        "Open Web Dashboard ↗",
                        Action::OpenUrl(url),
                        on_action,
                    )))
                })
                .when(props.web_url.is_none(), |el| {
                    el.child(parts::quiet(
                        "Sign in under Account & Teams to manage cloud keys and GitHub connections for team repositories.",
                        pal,
                    ))
                })
                .into_any_element(),
        ))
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
    let tabs = [
        (SettingsTab::General, "General"),
        (SettingsTab::Account, "Account & Teams"),
        (SettingsTab::Policies, "Repository Policies"),
        (SettingsTab::CloudKeys, "Cloud Keys"),
    ];
    let body: AnyElement = match props.tab {
        SettingsTab::General => general_tab(props, pal, &on_action),
        SettingsTab::Account => account_tab(props, pal, &on_action),
        SettingsTab::Policies => policies_tab(props, pal, &on_action),
        SettingsTab::CloudKeys => cloud_keys_tab(props, pal, &on_action),
    };
    v_flex()
        .id("settings")
        .size_full()
        .child(
            h_flex()
                .px_5()
                .py_3()
                .gap_2()
                .items_center()
                .border_b_1()
                .border_color(c(pal.line))
                .child(UiIcon::new("settings", 16.))
                .child(parts::title("Settings", pal)),
        )
        .child(
            h_flex()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(
                    v_flex()
                        .w(px(176.))
                        .flex_none()
                        .h_full()
                        .p_3()
                        .gap(px(2.))
                        .border_r_1()
                        .border_color(c(pal.line))
                        .children(tabs.into_iter().map(|(tab, label)| {
                            let selected = props.tab == tab;
                            let cb = on_action.clone();
                            h_flex()
                                .id(SharedString::from(format!("settings-tab-{label}")))
                                .test_support()
                                .role(Role::Tab)
                                .aria_label(label)
                                .h(px(30.))
                                .px_3()
                                .items_center()
                                .rounded(brand::RADIUS_CONTROL)
                                .cursor_pointer()
                                .when(selected, |el| el.bg(c(pal.surface_2)))
                                .text_size(brand::TEXT_12)
                                .text_color(if selected { c(pal.ink) } else { c(pal.ink_2) })
                                .font_weight(if selected {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .hover(|s| s.bg(c(pal.surface_2)).text_color(c(pal.ink)))
                                .on_click(move |_, window, cx| {
                                    cb.emit(Action::SetSettingsTab(tab), window, cx)
                                })
                                .child(label)
                        })),
                )
                .child(
                    div()
                        .id("settings-scroll")
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .overflow_y_scroll()
                        .p_5()
                        .child(body),
                ),
        )
        .into_any_element()
}
