//! Settings: dedicated 2-column settings view with 5 clear tabs:
//! - General (appearance, start at login, notifications, core & updates)
//! - Account & Teams (GitHub sign-in, personal workspace, team list, native + Create team)
//! - Repositories (tracked Git repos & folders, project links, team sync, track from disk)
//! - Repository Policies (live read-only team policies + local-only summary + Edit in Web)
//! - Cloud Keys (scoped cloud keys overview + Manage in Web)

use desktop_model::app::{SettingsTab, ThemeChoice};
use desktop_model::moves::{NEW_REPOSITORIES_HEADING, NewRepositoriesProps};
use desktop_model::props::{Action, SettingsProps};
use desktop_model::style::Tone;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, FontWeight, IntoElement, ParentElement as _, Role, SharedString, Styled as _,
    TestSupportExt as _, Window, div, prelude::*, px,
};

use crate::brand::{self, Palette, color as c};
use crate::hot_bridge::{UiCallback, UiSlots};
use crate::widgets::{ProjectBadge, ProviderIcon, UiIcon};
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
        .child(crate::shell::choices(
            id,
            &n.choices,
            n.enabled,
            Action::SetNewRepositories,
            on_action,
        ))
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

    let handover_choices: [(&'static str, &'static str, Option<&'static str>); 5] = [
        ("ask", "Ask each time", None),
        ("claude-code", "Claude Code", Some("claude-code")),
        ("antigravity", "Antigravity", Some("antigravity")),
        ("codex", "Codex", Some("codex")),
        ("cursor", "Grok Build", Some("cursor")),
    ];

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
                        .child(parts::quiet(
                            "Follow macOS appearance or choose Light / Dark.",
                            pal,
                        )),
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
            "Continue",
            pal,
            v_flex()
                .gap_3()
                .child(
                    v_flex()
                        .gap(px(2.))
                        .child(parts::body("Continue in", pal))
                        .child(parts::quiet(
                            "Default provider for one-click Continue buttons and notifications.",
                            pal,
                        )),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .flex_wrap()
                        .children(handover_choices.into_iter().map(|(word, label, icon)| {
                            let selected = props.continue_with == word;
                            let disabled = props.continue_with_busy || !props.may_write;
                            let cb = on_action.clone();
                            let choice = word.to_owned();
                            h_flex()
                                .id(SharedString::from(format!("continue-with-{word}")))
                                .test_support()
                                .role(Role::RadioButton)
                                .aria_label(label)
                                .h(px(30.))
                                .px(px(10.))
                                .gap(px(6.))
                                .items_center()
                                .rounded(brand::RADIUS_CONTROL)
                                .border_1()
                                .border_color(c(if selected { pal.ink } else { pal.line }))
                                .bg(c(if selected { pal.surface_2 } else { pal.ground }))
                                .text_size(brand::TEXT_12)
                                .font_weight(if selected {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .text_color(c(if disabled {
                                    pal.ink_3
                                } else if selected {
                                    pal.ink
                                } else {
                                    pal.ink_2
                                }))
                                .when(!disabled, |el| {
                                    el.cursor_pointer()
                                        .hover(|s| s.bg(c(pal.surface_2)).text_color(c(pal.ink)))
                                        .on_click(move |_, window, cx| {
                                            cb.emit(
                                                Action::SetContinueWith(choice.clone()),
                                                window,
                                                cx,
                                            )
                                        })
                                })
                                .when_some(icon, |el, w| {
                                    el.child(ProviderIcon::muted(w, 13., disabled))
                                })
                                .child(label)
                        })),
                )
                .when_some(props.continue_with_error.clone(), |el, err| {
                    el.child(parts::banner("continue-with-error", &err, Tone::Stop, pal))
                })
                .into_any_element(),
        ))
        .when_some(props.fetch_up_to.as_ref(), |el, f| {
            el.child(section_card(
                "Project files",
                pal,
                fetch_up_to(f, pal, on_action),
            ))
        })
        .when_some(props.new_repositories.clone(), |el, n| {
            el.child(section_card(
                NEW_REPOSITORIES_HEADING,
                pal,
                new_repositories("settings-new-repositories", &n, pal, on_action),
            ))
        })
        .when_some(props.share_counts, |el, on| {
            el.child(section_card(
                "Pilot",
                pal,
                v_flex()
                    .gap_3()
                    .child(
                        h_flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(
                                v_flex()
                                    .gap(px(2.))
                                    .child(parts::body("Share counts with rondun's owner", pal))
                                    .child(parts::quiet(
                                        "When they change: the weekly numbers only, with a random pilot id. No code, no conversation, no names.",
                                        pal,
                                    )),
                            )
                            .child(parts::plain(
                                "share-counts",
                                if on { "Turn off" } else { "Turn on" }.to_owned(),
                                Action::SetShareCounts(!on),
                                on_action,
                            )),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(parts::quiet(
                                "Saw something of yours shared that shouldn't be? Tell rondun's owner.",
                                pal,
                            ))
                            .child(parts::plain(
                                "report-to-owner",
                                "Report this to rondun's owner".to_owned(),
                                Action::ReportToOwner,
                                on_action,
                            )),
                    )
                    .into_any_element(),
            ))
        })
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
                    el.child(parts::banner(
                        "start-at-login-failed",
                        &why,
                        Tone::Stop,
                        pal,
                    ))
                })
                .child(if props.notifications_off {
                    parts::banner("notifications-off", &props.notifications, Tone::Warn, pal)
                } else {
                    parts::quiet(props.notifications.clone(), pal).into_any_element()
                })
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
                                    .child(parts::ghost(
                                        SharedString::from(format!("team-people-{}", t.id)),
                                        "People",
                                        Action::OpenPeople(t.id.clone()),
                                        on_action,
                                    ))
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

fn repositories_tab(
    props: &SettingsProps,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let ok = pal.signal(Tone::Ok);
    v_flex()
        .gap_4()
        .max_w(px(680.))
        .child(section_card(
            "Repositories on this computer",
            pal,
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap_4()
                .child(div().flex_1().min_w_0().child(parts::quiet(
                    "Coding providers automatically discover repositories when a session runs. Track additional folders, assign repos to projects, or sync them to a team here.",
                    pal,
                )))
                .child(
                    v_flex()
                        .flex_none()
                        .gap_2()
                        .items_end()
                        .child(parts::primary(
                            "settings-track-folder",
                            "+ Track folder…",
                            Action::OpenAddRepo,
                            on_action,
                        ))
                        .when_some(props.move_button.clone(), |el, label| {
                            el.child(parts::plain(
                                "settings-move-to-team",
                                label,
                                Action::OpenMoveList,
                                on_action,
                            ))
                        }),
                )
                .into_any_element(),
        ))
        .when_some(props.repo_manage_error.clone(), |el, err| {
            el.child(parts::banner("settings-repo-error", &err, Tone::Stop, pal))
        })
        .when(props.repos.is_empty(), |el| {
            el.child(section_card(
                "No repositories tracked yet",
                pal,
                parts::quiet(
                    "Start a session in any connected provider or click + Track folder… above.",
                    pal,
                )
                .into_any_element(),
            ))
        })
        .when(!props.repos.is_empty(), |el| {
            el.child(v_flex().gap_2().children(props.repos.iter().map(|r| {
                let source_tag = r
                    .remote
                    .clone()
                    .unwrap_or_else(|| "Local folder".to_owned());
                v_flex()
                    .p(px(14.))
                    .gap_2()
                    .rounded(brand::RADIUS_PANEL)
                    .bg(c(pal.surface))
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(UiIcon::muted(if r.is_git { "repo" } else { "folder" }, 14.))
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c(pal.ink))
                                    .child(r.name.clone()),
                            )
                            .child(
                                div()
                                    .px(px(6.))
                                    .py(px(1.))
                                    .rounded(brand::RADIUS_CONTROL)
                                    .bg(c(pal.surface_2))
                                    .text_size(px(11.))
                                    .text_color(c(pal.ink_2))
                                    .child(source_tag),
                            )
                            .when(r.checkout_count > 1, |row| {
                                row.child(
                                    div()
                                        .px(px(6.))
                                        .py(px(1.))
                                        .rounded(brand::RADIUS_CONTROL)
                                        .bg(c(pal.surface_2))
                                        .text_size(px(11.))
                                        .text_color(c(pal.ink_3))
                                        .child(format!("{} worktrees", r.checkout_count)),
                                )
                            })
                            .child(div().flex_1())
                            .child(parts::ghost(
                                SharedString::from(format!("settings-open-repo-{}", r.id)),
                                "Open folder",
                                Action::OpenPath(r.folder.clone()),
                                on_action,
                            )),
                    )
                    .child(parts::mono(r.folder.clone(), pal).truncate())
                    .child(
                        h_flex()
                            .pt_1()
                            .gap_2()
                            .items_center()
                            .flex_wrap()
                            .when_some(r.project_name.clone(), |row, pname| {
                                row.child(
                                    h_flex()
                                        .h(px(24.))
                                        .px(px(7.))
                                        .gap(px(6.))
                                        .items_center()
                                        .rounded(brand::RADIUS_CONTROL)
                                        .bg(c(pal.surface_2))
                                        .child(ProjectBadge::new(pname.clone(), 15.))
                                        .child(
                                            div()
                                                .text_size(brand::TEXT_12)
                                                .text_color(c(pal.ink))
                                                .child(pname),
                                        ),
                                )
                                .when(r.can_unlink, |row| {
                                    row.child(
                                        parts::ghost(
                                            SharedString::from(format!(
                                                "settings-unlink-{}",
                                                r.id
                                            )),
                                            "Unlink",
                                            Action::UnlinkRepoProject(r.id.clone()),
                                            on_action,
                                        )
                                        .disabled(!props.may_write),
                                    )
                                })
                            })
                            .when(r.project_name.is_none(), |row| {
                                row.child(parts::quiet("No project", pal)).children(
                                    props.projects.iter().take(4).map(|(pid, pname)| {
                                        parts::plain(
                                            SharedString::from(format!(
                                                "settings-link-{}-to-{pid}",
                                                r.id
                                            )),
                                            format!("+ {pname}"),
                                            Action::LinkExistingRepo {
                                                repo: r.id.clone(),
                                                from_project: None,
                                                to_project: pid.clone(),
                                            },
                                            on_action,
                                        )
                                        .disabled(!props.may_write)
                                    }),
                                )
                            })
                            .child(div().flex_1())
                            .when_some(r.team_name.clone(), |row, tname| {
                                row.child(
                                    div()
                                        .px(px(6.))
                                        .py(px(2.))
                                        .rounded(brand::RADIUS_CONTROL)
                                        .bg(c(ok.wash))
                                        .text_color(c(ok.text))
                                        .text_size(px(11.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .child(tname),
                                )
                                .child(
                                    parts::ghost(
                                        SharedString::from(format!("settings-leave-{}", r.id)),
                                        "Keep local only",
                                        Action::LeaveRepoTeam(r.id.clone()),
                                        on_action,
                                    )
                                    .disabled(!props.may_write),
                                )
                            })
                            .when(r.is_local_only, |row| {
                                row.child(parts::quiet("Local only", pal)).children(
                                    props.available_teams.iter().map(|(tid, tname)| {
                                        parts::ghost(
                                            SharedString::from(format!(
                                                "settings-join-{}-{tid}",
                                                r.id
                                            )),
                                            format!("Share with {tname}"),
                                            Action::JoinRepoTeam {
                                                repo: r.id.clone(),
                                                team: tid.clone(),
                                            },
                                            on_action,
                                        )
                                        .disabled(!props.may_write)
                                    }),
                                )
                            }),
                    )
                    .when_some(r.moving.clone(), |el, line| {
                        el.child(moving_line(&format!("settings-moving-{}", r.id), &line, pal))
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
            })))
        })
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
        (SettingsTab::Repositories, "Repositories"),
        (SettingsTab::Policies, "Policies"),
        (SettingsTab::CloudKeys, "Cloud Keys"),
    ];
    let body: AnyElement = match props.tab {
        SettingsTab::General => general_tab(props, pal, &on_action),
        SettingsTab::Account => account_tab(props, pal, &on_action),
        SettingsTab::Repositories => repositories_tab(props, pal, &on_action),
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

/// "Fetch files by itself up to": one choice each, like the handover choices.
fn fetch_up_to(
    f: &desktop_model::media::FetchSettingProps,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    v_flex()
        .gap_3()
        .child(
            v_flex()
                .gap(px(2.))
                .child(parts::body(f.title.clone(), pal))
                .child(parts::quiet(f.note.clone(), pal)),
        )
        .child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .children(f.choices.iter().map(|choice| {
                    let selected = choice.selected;
                    let disabled = !f.enabled;
                    let cb = on_action.clone();
                    let bytes = choice.bytes;
                    h_flex()
                        .id(SharedString::from(format!("fetch-up-to-{bytes}")))
                        .test_support()
                        .role(Role::RadioButton)
                        .aria_label(SharedString::from(format!("{} {}", f.title, choice.label)))
                        .h(px(30.))
                        .px(px(10.))
                        .items_center()
                        .rounded(brand::RADIUS_CONTROL)
                        .border_1()
                        .border_color(c(if selected { pal.ink } else { pal.line }))
                        .bg(c(if selected { pal.surface_2 } else { pal.ground }))
                        .text_size(brand::TEXT_12)
                        .font_weight(if selected {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(c(if disabled {
                            pal.ink_3
                        } else if selected {
                            pal.ink
                        } else {
                            pal.ink_2
                        }))
                        .when(!disabled && !selected, |el| {
                            el.cursor_pointer()
                                .hover(|s| s.bg(c(pal.surface_2)).text_color(c(pal.ink)))
                                .on_click(move |_, window, cx| {
                                    cb.emit(Action::SetFetchUpTo(bytes), window, cx)
                                })
                        })
                        .child(choice.label.clone())
                })),
        )
        .when_some(f.said.clone(), |el, err| {
            el.child(parts::banner("fetch-up-to-said", &err, Tone::Stop, pal))
        })
        .into_any_element()
}
