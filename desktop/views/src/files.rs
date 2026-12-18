//! Projects & Project Files:
//! - Hub: clean 2-row project cards (workspace, status, live writing/reading count, linked repos)
//!   plus local-only repos and `+ Add repo`.
//! - Detail: compact 2-line header, split Folder Tree (`Tree | Attention | Recent` + search +
//!   `+ New file`), and right-hand File Inspector with local version history and Restore.

use desktop_model::files::{
    ContentFormat, ContentProps, FileRowProps, FileTreeRowProps, FilesProps, FilesViewMode,
    HistoryProps, InspectorTab, NeedProps, OpenProjectProps, ProjectRepoProps, ProjectRowProps,
    ProjectTab,
};
use desktop_model::free_space::{GatedProps, SpaceProps};
use desktop_model::props::Action;
use desktop_model::style::Tone;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, ExternalPaths, FontWeight, IntoElement, ParentElement as _, Pixels, Role,
    SharedString, Styled as _, TestSupportExt as _, Window, div, prelude::*, px,
};

use crate::brand::{self, Palette, color as c};
use crate::hot_bridge::{UiCallback, UiSlots};
use crate::parts;
use crate::widgets::{MarkdownDoc, PlanBar, ProjectBadge, ProviderIcon, UiIcon};

fn activity_suffix(writing: u32, reading: u32) -> Option<String> {
    match (writing, reading) {
        (0, 0) => None,
        (w, 0) => Some(format!("{w} writing")),
        (0, r) => Some(format!("{r} reading")),
        (w, r) => Some(format!("{w} writing, {r} reading")),
    }
}

/// A row that needs the person: the sentence in its signal's colours, the files it names, and
/// its buttons.
fn need(n: &NeedProps, pal: &Palette, on_action: &UiCallback<Action>) -> AnyElement {
    let s = pal.signal(n.tone);
    let off = n.busy || !n.enabled;
    let mut buttons = h_flex().gap_2().items_center().flex_wrap();
    for (i, (word, label)) in n.choices.iter().enumerate() {
        let id = SharedString::from(format!("choice-{word}-{}", n.id));
        let action = Action::FolderDecision(n.project.clone(), word.clone());
        let b = if i == 0 {
            parts::primary(id, label.clone(), action, on_action).loading(n.busy)
        } else {
            parts::plain(id, label.clone(), action, on_action)
        };
        buttons = buttons.child(b.disabled(off));
    }
    if let Some(path) = &n.reveal {
        buttons = buttons.child(parts::plain(
            SharedString::from(format!("reveal-{}", n.id)),
            "Show both in the folder",
            Action::RevealPath(path.clone()),
            on_action,
        ));
    }
    if let Some((team, label)) = &n.share {
        buttons = buttons.child(
            parts::primary(
                SharedString::from(format!("share-{}", n.id)),
                label.clone(),
                // Held for the undo, as on Sessions.
                Action::HoldShare(n.project.clone(), team.clone()),
                on_action,
            )
            .loading(n.busy)
            .disabled(off),
        );
    }
    v_flex()
        .id(SharedString::from(format!("need-{}", n.id)))
        .test_support()
        .role(Role::Group)
        .aria_label(SharedString::from(n.text.clone()))
        .w_full()
        .gap_2()
        .px_4()
        .py_3()
        .rounded(brand::RADIUS_PANEL)
        .bg(c(s.wash))
        .child(
            div()
                .text_color(c(s.text))
                .font_weight(FontWeight::MEDIUM)
                .child(n.text.clone()),
        )
        .when(!n.names.is_empty(), |el| {
            el.child(
                v_flex()
                    .gap(px(2.))
                    .children(n.names.iter().map(|name| parts::mono(name.clone(), pal))),
            )
        })
        .when_some(n.said.clone(), |el, said| {
            el.child(parts::banner(
                &format!("said-{}", n.id),
                &said,
                Tone::Stop,
                pal,
            ))
        })
        .child(buttons)
        .into_any_element()
}

/// The "Synced on this machine" switch, drawn as a button that shows whether it is on.
fn follow(p: &ProjectRowProps, on_action: &UiCallback<Action>) -> Button {
    let cb = on_action.clone();
    let (id, to) = (p.id.clone(), !p.follow);
    Button::new(SharedString::from(format!("follow-{}", p.id)))
        .ghost()
        .xsmall()
        .label(p.follow_label.clone())
        .selected(p.follow)
        .loading(p.follow_busy)
        .disabled(p.follow_busy || !p.enabled)
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            cb.emit(Action::SetFollow(id.clone(), to), window, cx)
        })
}

/// Clean tonal project row on the Projects Hub: distinct monogram badge, live session indicator,
/// zero duplicate local pills, honest doc counts, and clean repository chips.
fn project_card(
    p: &ProjectRowProps,
    grouped: bool,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let s = pal.signal(p.tone);
    let ok = pal.signal(Tone::Ok);
    let cb = on_action.clone();
    let id = p.id.clone();
    let files_str = match (p.is_local_only, p.file_count) {
        (_, 0) => "No docs yet".to_owned(),
        (true, 1) => "1 doc".to_owned(),
        (true, n) => format!("{n} docs & plans"),
        (false, 1) => "1 shared doc".to_owned(),
        (false, n) => format!("{n} shared docs & plans"),
    };
    let files_str = match &p.not_here {
        Some(n) => format!("{files_str} · {n}"),
        None => files_str,
    };
    let live_activity = if p.active_sessions == 0 {
        activity_suffix(p.active_writing, p.active_reading)
    } else {
        None
    };
    let show_status_pill = !p.is_local_only || p.needs_you;
    let show_workspace_pill = !grouped && (!p.is_local_only || !show_status_pill);
    let workspace =
        p.team_name
            .as_deref()
            .unwrap_or(if p.is_local_only { "Local" } else { "Team" });

    let folder_cb = on_action.clone();
    let folder = p.folder.clone();

    h_flex()
        .id(SharedString::from(format!("project-card-{}", p.id)))
        .test_support()
        .role(Role::Button)
        .aria_label(SharedString::from(format!("{}: {}", p.name, p.sentence)))
        .w_full()
        .gap_3()
        .px_4()
        .py_3()
        .items_start()
        .rounded(brand::RADIUS_PANEL)
        .bg(c(pal.surface))
        .cursor_pointer()
        .hover(|st| st.bg(c(pal.surface_2)))
        .on_click(move |_, window, cx| cb.emit(Action::OpenProject(id.clone()), window, cx))
        .child(
            div()
                .pt(px(2.))
                .child(ProjectBadge::new(p.name.clone(), 32.)),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(6.))
                // Row 1: Name, live active badge, single meaningful scope/status pill, controls
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .id(SharedString::from(format!("project-{}", p.id)))
                                .text_size(brand::TEXT_15)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c(pal.ink))
                                .child(p.name.clone()),
                        )
                        .when(p.active_sessions > 0, |el| {
                            el.child(
                                h_flex()
                                    .px(px(6.))
                                    .py(px(1.))
                                    .gap(px(5.))
                                    .items_center()
                                    .rounded(brand::RADIUS_CONTROL)
                                    .bg(c(ok.wash))
                                    .child(
                                        div()
                                            .size(px(5.))
                                            .rounded_full()
                                            .bg(c(ok.mark)),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(c(ok.text))
                                            .child(format!("{} active", p.active_sessions)),
                                    ),
                            )
                        })
                        .when(show_workspace_pill, |el| {
                            el.child(
                                div()
                                    .px(px(6.))
                                    .py(px(1.))
                                    .rounded(brand::RADIUS_CONTROL)
                                    .bg(c(pal.surface_2))
                                    .text_size(px(11.))
                                    .text_color(c(pal.ink_2))
                                    .child(workspace.to_owned()),
                            )
                        })
                        .when(show_status_pill, |el| {
                            el.child(
                                div()
                                    .px(px(6.))
                                    .py(px(1.))
                                    .rounded(brand::RADIUS_CONTROL)
                                    .bg(c(s.wash))
                                    .text_color(c(s.text))
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(p.sentence.clone()),
                            )
                        })
                        .when_some(live_activity, |el, txt| {
                            el.child(parts::quiet(format!("· {txt}"), pal))
                        })
                        .child(div().flex_1())
                        .child(
                            h_flex()
                                .id(SharedString::from(format!("project-actions-{}", p.id)))
                                .flex_none()
                                .gap_1()
                                .items_center()
                                .on_click(|_, _, cx| cx.stop_propagation())
                                .when(p.has_follow, |el| el.child(follow(p, on_action)))
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "open-folder-{}",
                                        p.id
                                    )))
                                    .ghost()
                                    .small()
                                    .label("Open folder")
                                    .on_click(move |_, window, cx| {
                                        cx.stop_propagation();
                                        folder_cb.emit(
                                            Action::OpenPath(folder.clone()),
                                            window,
                                            cx,
                                        )
                                    }),
                                ),
                        ),
                )
                // Row 2: Linked repositories -> honest doc & plan count
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .flex_wrap()
                        .when(p.repo_details.is_empty(), |el| {
                            el.child(parts::quiet("No repositories linked", pal))
                                .child(parts::quiet("·", pal))
                        })
                        .children(p.repo_details.iter().map(|r| {
                            h_flex()
                                .px(px(7.))
                                .h(px(22.))
                                .gap(px(5.))
                                .items_center()
                                .rounded(brand::RADIUS_CONTROL)
                                .bg(c(pal.ground))
                                .border_1()
                                .border_color(c(pal.line))
                                .text_size(px(11.5))
                                .text_color(c(pal.ink_2))
                                .child(UiIcon::muted(
                                    if r.is_git { "repo" } else { "folder" },
                                    11.5,
                                ))
                                .child(r.name.clone())
                                .when(r.mode_tag != "local", |chip| {
                                    chip.child(
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(c(pal.ink_3))
                                            .child(r.mode_tag.clone()),
                                    )
                                })
                        }))
                        .when(!p.repo_details.is_empty(), |el| {
                            el.child(parts::quiet("·", pal))
                        })
                        .child(parts::quiet(files_str, pal))
                        .when(!p.shortcuts.is_empty(), |el| {
                            el.child(parts::quiet(
                                format!("· reads {}", p.shortcuts.join(", ")),
                                pal,
                            ))
                        }),
                )
                .when_some(p.follow_said.clone(), |el, said| {
                    el.child(parts::banner(
                        &format!("follow-said-{}", p.id),
                        &said,
                        Tone::Stop,
                        pal,
                    ))
                }),
        )
        .into_any_element()
}

/// Flat file row for `Attention` and `Recent` modes.
fn flat_file_row(
    f: &FileRowProps,
    project: &str,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let s = pal.signal(f.tone);
    let cb = on_action.clone();
    let (p, id) = (project.to_owned(), f.id.clone());
    let spoken = match &f.reason {
        Some(r) => format!("{}: {}, {}", f.path, f.word, r),
        None => format!("{}: {}", f.path, f.word),
    };
    h_flex()
        .id(SharedString::from(format!("file-{}", f.id)))
        .test_support()
        .role(Role::Button)
        .aria_label(SharedString::from(spoken))
        .w_full()
        .min_h(px(36.))
        .px_4()
        .py_1()
        .gap_2()
        .items_center()
        .border_b_1()
        .border_color(c(pal.line))
        .cursor_pointer()
        .when(f.open, |el| el.bg(c(pal.surface_2)))
        .hover(|st| st.bg(c(pal.surface)))
        .on_click(move |ev, window, cx| {
            if ev.click_count() >= 2 {
                cb.emit(
                    Action::OpenFileFullScreen(p.clone(), id.clone()),
                    window,
                    cx,
                )
            } else {
                cb.emit(Action::OpenFileHistory(p.clone(), id.clone()), window, cx)
            }
        })
        .child(crate::media::file_icon(f, !f.visibility.is_empty(), 22.))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(1.))
                .child(parts::mono(f.path.clone(), pal).truncate())
                .when_some(f.reason.clone(), |el, r| {
                    el.child(parts::quiet(r, pal).truncate())
                })
                .children(crate::media::row_detail(f, pal))
                .children(crate::media::row_said(f, pal).filter(|_| !f.open)),
        )
        .children(crate::media::row_end(f, project, pal, on_action))
        .when(f.needs_attention, |el| {
            el.child(
                div()
                    .px(px(6.))
                    .py(px(1.))
                    .rounded(brand::RADIUS_CONTROL)
                    .bg(c(s.wash))
                    .text_color(c(s.text))
                    .text_size(px(11.))
                    .child(f.word.clone()),
            )
        })
        .child(parts::quiet(f.when.clone(), pal))
        .into_any_element()
}

/// One indented folder or file row in the collapsible Folder Tree.
/// The tick before a file that may be deleted with others.
fn select_box(f: &FileRowProps, pal: &Palette, on_action: &UiCallback<Action>) -> AnyElement {
    let cb = on_action.clone();
    let id = f.id.clone();
    div()
        .id(SharedString::from(format!("select-{}", f.id)))
        .test_support()
        .role(Role::Button)
        .aria_label(SharedString::from(format!(
            "{} {}",
            if f.selected { "Untick" } else { "Tick" },
            f.path
        )))
        .w(px(14.))
        .h(px(14.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(3.))
        .border_1()
        .border_color(c(if f.selected { pal.ink } else { pal.line }))
        .when(f.selected, |el| el.bg(c(pal.ink)))
        .cursor_pointer()
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            cb.emit(Action::ToggleFileSelected(id.clone()), window, cx)
        })
        .when(f.selected, |el| el.child(UiIcon::new("check", 10.)))
        .into_any_element()
}

fn tree_row(
    r: &FileTreeRowProps,
    project: &str,
    select: bool,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let indent = 12. + (r.depth as f32 * 16.);
    if r.is_folder {
        let cb = on_action.clone();
        let dir = r.full_path.clone();
        let warn = pal.signal(Tone::Warn);
        let delete_dir = r.full_path.clone();
        return h_flex()
            .id(SharedString::from(format!("dir-{}", r.full_path)))
            .test_support()
            .role(Role::Button)
            .aria_label(SharedString::from(format!(
                "Folder {}, {} files",
                r.full_path, r.file_count
            )))
            .h(px(30.))
            .pl(px(indent))
            .pr_3()
            .gap(px(6.))
            .items_center()
            .cursor_pointer()
            .hover(|st| st.bg(c(pal.surface)))
            .on_click(move |_, window, cx| cb.emit(Action::ToggleDir(dir.clone()), window, cx))
            .child(UiIcon::muted(
                if r.expanded {
                    "chevron-down"
                } else {
                    "chevron-right"
                },
                12.,
            ))
            .child(UiIcon::muted(
                if r.is_personal {
                    "lock"
                } else if r.expanded {
                    "folder-open"
                } else {
                    "folder"
                },
                13.,
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(brand::TEXT_13)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c(pal.ink))
                    .truncate()
                    .child(r.name.clone()),
            )
            .when(r.is_personal, |el| el.child(parts::quiet("Only you", pal)))
            .when(r.attention_count > 0 && !r.expanded, |el| {
                el.child(
                    div()
                        .px(px(5.))
                        .rounded(brand::RADIUS_CONTROL)
                        .bg(c(warn.wash))
                        .text_color(c(warn.text))
                        .text_size(px(11.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(r.attention_count.to_string()),
                )
            })
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(c(pal.ink_3))
                    .child(r.file_count.to_string()),
            )
            .when(select && r.deletable, |el| {
                el.child(
                    parts::ghost(
                        SharedString::from(format!("delete-dir-{}", r.full_path)),
                        "Delete folder",
                        Action::AskDeleteFolder(delete_dir),
                        on_action,
                    )
                    .accessibility_label(format!("Delete folder {}", r.full_path))
                    .xsmall(),
                )
            })
            .into_any_element();
    }

    let Some(f) = &r.file else {
        return parts::nothing();
    };
    let s = pal.signal(f.tone);
    let cb = on_action.clone();
    let (p, id) = (project.to_owned(), f.id.clone());
    let spoken = match &f.reason {
        Some(reason) => format!("{}: {}, {}", f.path, f.word, reason),
        None => format!("{}: {}", f.path, f.word),
    };
    h_flex()
        .id(SharedString::from(format!("tree-file-{}", f.id)))
        .test_support()
        .role(Role::Button)
        .aria_label(SharedString::from(spoken))
        .min_h(px(30.))
        .pl(px(indent + 18.))
        .pr_3()
        .gap(px(6.))
        .items_center()
        .cursor_pointer()
        .when(f.open, |el| el.bg(c(pal.surface_2)))
        .hover(|st| st.bg(c(pal.surface)))
        .when(select && f.selectable, |el| {
            el.child(select_box(f, pal, on_action))
        })
        .on_click(move |ev, window, cx| {
            if ev.click_count() >= 2 {
                cb.emit(
                    Action::OpenFileFullScreen(p.clone(), id.clone()),
                    window,
                    cx,
                )
            } else {
                cb.emit(Action::OpenFileHistory(p.clone(), id.clone()), window, cx)
            }
        })
        .child(crate::media::file_icon(f, r.is_personal, 20.))
        .child(
            v_flex()
                .flex_1()
                .min_w(px(96.))
                .py(px(3.))
                .child(
                    div()
                        .text_size(brand::TEXT_13)
                        .text_color(c(pal.ink))
                        .truncate()
                        .child(r.name.clone()),
                )
                .children(crate::media::row_detail(f, pal))
                .children(crate::media::row_said(f, pal).filter(|_| !f.open)),
        )
        .children(crate::media::row_end(f, project, pal, on_action))
        .when(f.needs_attention, |el| {
            el.child(
                div()
                    .px(px(5.))
                    .rounded(brand::RADIUS_CONTROL)
                    .bg(c(s.wash))
                    .text_color(c(s.text))
                    .text_size(px(11.))
                    .child(f.word.clone()),
            )
        })
        .child(
            div()
                .text_size(px(11.))
                .text_color(c(pal.ink_3))
                .child(f.when.clone()),
        )
        .into_any_element()
}

/// A button the server may refuse, with why beside it.
fn gated(
    id: &'static str,
    g: &GatedProps,
    action: Action,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    h_flex()
        .gap_2()
        .items_center()
        .flex_wrap()
        .child(parts::plain(id, g.label.clone(), action, on_action).disabled(!g.enabled))
        .when_some(g.reason.clone(), |el, why| el.child(parts::quiet(why, pal)))
        .into_any_element()
}

/// What waits for the person's yes, and what was said after: above the list.
fn space_panel(sp: &SpaceProps, pal: &Palette, on_action: &UiCallback<Action>) -> AnyElement {
    let stop = pal.signal(Tone::Stop);
    v_flex()
        .w_full()
        .gap_2()
        .when(sp.team && sp.selected > 0, |el| {
            el.child(
                h_flex()
                    .mx_4()
                    .mt_2()
                    .gap_2()
                    .items_center()
                    .flex_wrap()
                    .child(
                        parts::plain(
                            "delete-selected",
                            format!("Delete selected ({})", sp.selected),
                            Action::AskDeleteSelected,
                            on_action,
                        )
                        .disabled(sp.busy),
                    )
                    .child(
                        parts::ghost(
                            "clear-selection",
                            "Clear selection",
                            Action::ClearFileSelection,
                            on_action,
                        )
                        .disabled(sp.busy),
                    ),
            )
        })
        .when_some(sp.confirm.clone(), |el, q| {
            el.child(
                v_flex()
                    .id("free-space-confirm")
                    .test_support()
                    .role(Role::Group)
                    .aria_label(SharedString::from(q.text.clone()))
                    .mx_4()
                    .mt_2()
                    .p(px(12.))
                    .gap_2()
                    .rounded(brand::RADIUS_PANEL)
                    .bg(c(stop.wash))
                    .child(
                        div()
                            .text_size(brand::TEXT_13)
                            .text_color(c(stop.text))
                            .child(q.text.clone()),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                parts::primary(
                                    "free-space-yes",
                                    q.yes.clone(),
                                    Action::ConfirmFreeSpace,
                                    on_action,
                                )
                                .loading(q.busy)
                                .disabled(q.busy),
                            )
                            .child(
                                parts::ghost(
                                    "free-space-cancel",
                                    "Cancel",
                                    Action::CancelFreeSpace,
                                    on_action,
                                )
                                .disabled(q.busy),
                            ),
                    ),
            )
        })
        .when_some(sp.said.clone(), |el, said| {
            el.child(
                v_flex()
                    .mx_4()
                    .mt_2()
                    .gap_1()
                    .child(parts::banner("free-space-said", &said.text, said.tone, pal))
                    .when(!said.refused.is_empty(), |el| {
                        el.child(parts::list(&said.refused, "·", pal))
                    }),
            )
        })
        .into_any_element()
}

/// The deleted files the team server keeps, each deleted permanently on a yes.
fn deleted_files(sp: &SpaceProps, pal: &Palette, on_action: &UiCallback<Action>) -> AnyElement {
    if sp.deleted_loading {
        return parts::loading_rows(3, pal);
    }
    if let Some(failed) = &sp.deleted_failed {
        return div()
            .p_4()
            .child(parts::banner("deleted-failed", failed, Tone::Stop, pal))
            .into_any_element();
    }
    v_flex()
        .w_full()
        .p_4()
        .gap_2()
        .child(parts::quiet(sp.deleted_note.clone(), pal))
        .when_some(sp.empty_button.clone(), |el, g| {
            el.child(gated(
                "empty-deleted",
                &g,
                Action::AskEmptyDeleted,
                pal,
                on_action,
            ))
        })
        .when_some(sp.deleted_empty.clone(), |el, empty| {
            el.child(parts::quiet(empty, pal))
        })
        .children(sp.deleted.iter().map(|r| {
            h_flex()
                .id(SharedString::from(format!("deleted-{}", r.id)))
                .test_support()
                .role(Role::Group)
                .aria_label(SharedString::from(r.path.clone()))
                .w_full()
                .min_h(px(30.))
                .gap_2()
                .items_center()
                .child(UiIcon::muted("file", 13.))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .text_size(brand::TEXT_13)
                                .text_color(c(pal.ink))
                                .truncate()
                                .child(r.path.clone()),
                        )
                        .child(parts::quiet(r.meta.clone(), pal).truncate()),
                )
                .when(r.purge, |el| {
                    el.child(
                        parts::plain(
                            SharedString::from(format!("purge-{}", r.id)),
                            "Delete permanently",
                            Action::AskPurgeFile(r.id.clone()),
                            on_action,
                        )
                        .accessibility_label(format!("Delete {} permanently", r.path))
                        .flex_none()
                        .disabled(sp.busy),
                    )
                })
        }))
        .into_any_element()
}

/// Renders the in-app content preview for a selected project file. Markdown files render styled
/// by default and can toggle to raw numbered lines; other text files render in monospace.
fn content_viewer(
    file_id: &str,
    content: &ContentProps,
    format: ContentFormat,
    comfortable: bool,
    pal: &Palette,
) -> AnyElement {
    if content.loading {
        return parts::loading_rows(4, pal);
    }
    if let Some(err) = &content.failed {
        return parts::banner("content-failed", err, Tone::Stop, pal);
    }
    if content.binary {
        return v_flex()
            .p_3()
            .gap_1()
            .rounded(brand::RADIUS_CONTROL)
            .border_1()
            .border_color(c(pal.line))
            .bg(c(if comfortable { pal.surface } else { pal.ground }))
            .child(parts::heading("Binary file", pal))
            .child(parts::quiet(
                format!("{} — press Open to view in its default app.", content.size),
                pal,
            ))
            .into_any_element();
    }
    let Some(text) = content.text.as_deref() else {
        return parts::quiet(
            "This file isn't available on disk yet. Press Open folder or wait for sync.",
            pal,
        )
        .into_any_element();
    };
    if text.is_empty() {
        return parts::quiet("Empty file.", pal).into_any_element();
    }

    if content.is_markdown && format == ContentFormat::Rendered {
        let md_id = format!("md-{}-{file_id}", if comfortable { "fs" } else { "side" });
        let doc = MarkdownDoc::new(md_id, text.to_owned(), comfortable);
        let body: AnyElement = if comfortable {
            doc.into_any_element()
        } else {
            div()
                .w_full()
                .min_w_0()
                .p_4()
                .rounded(brand::RADIUS_CONTROL)
                .border_1()
                .border_color(c(pal.line))
                .bg(c(pal.ground))
                .child(doc)
                .into_any_element()
        };
        return v_flex()
            .w_full()
            .min_w_0()
            .gap_3()
            .child(body)
            .when(content.truncated, |el| {
                el.child(parts::quiet(
                    "Showing first 256 KB — press Open to view the full file.",
                    pal,
                ))
            })
            .into_any_element();
    }

    v_flex()
        .w_full()
        .min_w_0()
        .gap_2()
        .child(
            v_flex()
                .w_full()
                .min_w_0()
                .p(if comfortable { px(16.) } else { px(12.) })
                .gap(px(2.))
                .rounded(brand::RADIUS_CONTROL)
                .border_1()
                .border_color(c(pal.line))
                .bg(c(if comfortable { pal.surface } else { pal.ground }))
                .font_family(brand::MONO)
                .text_size(brand::TEXT_12)
                .children(content.lines.iter().enumerate().map(|(i, line)| {
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .gap_2()
                        .items_start()
                        .child(
                            div()
                                .w(px(28.))
                                .flex_none()
                                .text_right()
                                .text_color(c(pal.ink_3))
                                .child(format!("{}", i + 1)),
                        )
                        .child(div().flex_1().min_w_0().text_color(c(pal.ink)).child(
                            if line.is_empty() {
                                " ".to_owned()
                            } else {
                                line.clone()
                            },
                        ))
                })),
        )
        .when(content.truncated || content.lines_truncated, |el| {
            let note = if content.truncated {
                "Showing first 256 KB — press Open to view the full file.".to_owned()
            } else {
                format!(
                    "Showing first {} of {} lines — press Open to view the full file.",
                    content.lines.len(),
                    content.line_count
                )
            };
            el.child(parts::quiet(note, pal))
        })
        .into_any_element()
}

/// Compact `Preview | Raw` segmented switch for Markdown files.
fn format_switch(
    active: ContentFormat,
    id_prefix: &'static str,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let seg = |suffix: &'static str, label: &'static str, fmt: ContentFormat| {
        let selected = active == fmt;
        let cb = on_action.clone();
        div()
            .id(SharedString::from(format!("{id_prefix}-{suffix}")))
            .px_2()
            .py(px(3.))
            .rounded(brand::RADIUS_CONTROL)
            .cursor_pointer()
            .text_size(brand::TEXT_12)
            .when(selected, |el| {
                el.bg(c(pal.surface_2))
                    .text_color(c(pal.ink))
                    .font_weight(FontWeight::MEDIUM)
            })
            .when(!selected, |el| {
                el.text_color(c(pal.ink_2))
                    .hover(|st| st.text_color(c(pal.ink)))
            })
            .on_click(move |_, window, cx| cb.emit(Action::SetContentFormat(fmt), window, cx))
            .child(label)
    };
    h_flex()
        .gap(px(2.))
        .p(px(2.))
        .rounded(brand::RADIUS_CONTROL)
        .bg(c(pal.ground))
        .border_1()
        .border_color(c(pal.line))
        .child(seg("rendered", "Preview", ContentFormat::Rendered))
        .child(seg("raw", "Raw", ContentFormat::Raw))
        .into_any_element()
}

/// Shared version-history body used by both the side inspector and the full-screen reader.
fn versions_list(
    hist: Option<&HistoryProps>,
    project_id: &str,
    comfortable: bool,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    match hist {
        Some(h) if h.loading => parts::loading_rows(2, pal),
        Some(h) if h.failed.is_some() => parts::banner(
            "history-failed",
            h.failed.as_deref().unwrap_or_default(),
            Tone::Stop,
            pal,
        ),
        Some(h) => v_flex()
            .gap_2()
            .when_some(h.said.clone(), |el, said| {
                el.child(parts::banner("restore-said", &said, Tone::Stop, pal))
            })
            .children(h.versions.iter().map(|v| {
                v_flex()
                    .id(SharedString::from(format!(
                        "{}version-{}",
                        if comfortable { "fs-" } else { "" },
                        v.n
                    )))
                    .test_support()
                    .role(Role::Group)
                    .aria_label(SharedString::from(format!(
                        "{} {}, {}",
                        v.kind, v.when, v.from
                    )))
                    .p(if comfortable { px(12.) } else { px(8.) })
                    .gap_1()
                    .rounded(brand::RADIUS_CONTROL)
                    .border_1()
                    .border_color(c(pal.line))
                    .bg(c(if comfortable { pal.surface } else { pal.ground }))
                    .when(!v.kept, |el| el.opacity(0.5))
                    .child(
                        h_flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(brand::TEXT_12)
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(v.kind.clone()),
                            )
                            .child(parts::quiet(v.when.clone(), pal)),
                    )
                    .child(parts::quiet(format!("{} · {}", v.from, v.size), pal))
                    .when(v.can_restore, |el| {
                        el.child(
                            div().pt_1().child(
                                parts::plain(
                                    SharedString::from(format!(
                                        "{}restore-{}",
                                        if comfortable { "fs-" } else { "" },
                                        v.n
                                    )),
                                    "Restore this version",
                                    Action::RestoreVersion(
                                        project_id.to_owned(),
                                        h.file.clone(),
                                        v.n,
                                    ),
                                    on_action,
                                )
                                .loading(v.busy)
                                .disabled(v.busy),
                            ),
                        )
                    })
            }))
            .into_any_element(),
        None => parts::quiet("Loading history…", pal).into_any_element(),
    }
}

/// Right-hand File Inspector showing file content, metadata, linked session plan, and versions.
fn inspector(
    o: &OpenProjectProps,
    pal: &Palette,
    slots: &mut UiSlots,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    // One live field for each provider's model, in the order the providers are offered.
    let mut model_fields: Vec<Option<AnyElement>> = o
        .start_options
        .iter()
        .map(|opt| slots.try_take(&format!("launch-model-{}", opt.tool)))
        .collect();
    let project = &o.project;
    let selected = o.selected_file.as_ref();
    let hist = o.history.as_ref();
    let start_providers = &o.start_providers;
    let other_projects = &o.other_projects;
    let file_move_error = o.file_move_error.as_deref();
    let Some(f) = selected else {
        return v_flex()
            .w_full()
            .min_w_0()
            .h_full()
            .bg(c(pal.surface))
            .p_4()
            .items_center()
            .justify_center()
            .gap_2()
            .child(UiIcon::muted("file", 20.))
            .child(
                parts::quiet(
                    "Select any file to preview, or double-click to read full screen.",
                    pal,
                )
                .text_center(),
            )
            .into_any_element();
    };
    let s = pal.signal(f.tone);
    let full = desktop_model::files::full_path(&project.folder, &f.path);
    let active_tab = hist.map_or(InspectorTab::Content, |h| h.tab);
    let active_format = hist.map_or(ContentFormat::Rendered, |h| h.format);
    let is_markdown = hist.is_some_and(|h| h.content.is_markdown);
    let version_count = hist.map_or(0, |h| h.versions.len());
    let copy_text = hist.and_then(|h| h.content.text.clone());

    let versions_body = v_flex()
        .gap_2()
        .when_some(o.space.purge_versions.clone(), |el, g| {
            el.child(div().pt_2().child(gated(
                "purge-versions",
                &g,
                Action::AskPurgeVersions,
                pal,
                on_action,
            )))
        })
        .child(versions_list(hist, &project.id, false, pal, on_action))
        .into_any_element();

    let tab_btn = |id: &'static str, label: String, tab: InspectorTab| {
        let selected = active_tab == tab;
        let cb = on_action.clone();
        div()
            .id(id)
            .px_2()
            .py(px(3.))
            .rounded(brand::RADIUS_CONTROL)
            .cursor_pointer()
            .text_size(brand::TEXT_12)
            .when(selected, |el| {
                el.bg(c(pal.surface_2))
                    .text_color(c(pal.ink))
                    .font_weight(FontWeight::MEDIUM)
            })
            .when(!selected, |el| el.text_color(c(pal.ink_2)))
            .on_click(move |_, window, cx| cb.emit(Action::SetInspectorTab(tab), window, cx))
            .child(label)
    };

    let versions_label = if version_count > 0 {
        format!("Versions ({version_count})")
    } else {
        "Versions".into()
    };

    let media_view = crate::media::file_view(f, &project.id, false, pal, on_action);
    let here = f.stored.as_ref().is_none_or(|st| st.here);
    let copy_text = copy_text.filter(|_| media_view.is_none());
    let tab_body: AnyElement = match active_tab {
        InspectorTab::Content => match (media_view, hist) {
            (Some(m), _) => m,
            (None, Some(h)) => content_viewer(&h.file, &h.content, active_format, false, pal),
            (None, None) => parts::loading_rows(4, pal),
        },
        InspectorTab::Versions => versions_body,
    };

    let header_dbl_cb = on_action.clone();
    let expand_cb = on_action.clone();

    v_flex()
        .id("file-inspector")
        .test_support()
        .w_full()
        .min_w_0()
        .h_full()
        .bg(c(pal.surface))
        .child(
            v_flex()
                .p_3()
                .gap_2()
                .border_b_1()
                .border_color(c(pal.line))
                .child(
                    h_flex()
                        .id("inspect-header-bar")
                        .gap_2()
                        .items_center()
                        .cursor_pointer()
                        .on_click(move |ev, window, cx| {
                            if ev.click_count() >= 2 {
                                header_dbl_cb.emit(Action::SetFileFullScreen(true), window, cx);
                            }
                        })
                        .child(
                            parts::mono(f.path.clone(), pal)
                                .flex_1()
                                .min_w_0()
                                .truncate(),
                        )
                        .child(
                            h_flex()
                                .id("inspect-fullscreen")
                                .test_support()
                                .role(Role::Button)
                                .aria_label("Open full screen")
                                .flex_none()
                                .h(px(24.))
                                .px(px(7.))
                                .gap(px(5.))
                                .items_center()
                                .rounded(brand::RADIUS_CONTROL)
                                .cursor_pointer()
                                .text_size(px(11.5))
                                .text_color(c(pal.ink_2))
                                .hover(|st| st.bg(c(pal.surface_2)).text_color(c(pal.ink)))
                                .on_click(move |_, window, cx| {
                                    cx.stop_propagation();
                                    expand_cb.emit(Action::SetFileFullScreen(true), window, cx);
                                })
                                .child(UiIcon::muted("maximize", 12.))
                                .child("Full screen"),
                        ),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .flex_wrap()
                        .child(
                            div()
                                .px(px(6.))
                                .py(px(1.))
                                .rounded(brand::RADIUS_CONTROL)
                                .bg(c(s.wash))
                                .text_color(c(s.text))
                                .text_size(px(11.))
                                .font_weight(FontWeight::MEDIUM)
                                .child(f.word.clone()),
                        )
                        .when(!f.visibility.is_empty(), |el| {
                            el.child(parts::quiet(f.visibility.clone(), pal))
                        })
                        .child(parts::quiet(format!("{} · {}", f.size, f.when), pal)),
                )
                .when_some(f.reason.clone(), |el, reason| {
                    el.child(parts::quiet(reason, pal))
                })
                .child(
                    h_flex()
                        .gap_2()
                        .pt_1()
                        .items_center()
                        .flex_wrap()
                        .when(here, |el| {
                            el.child(parts::plain(
                                "inspect-open",
                                "Open",
                                Action::OpenPath(full.clone()),
                                on_action,
                            ))
                            .child(parts::ghost(
                                "inspect-reveal",
                                "Show in Finder",
                                Action::RevealPath(full.clone()),
                                on_action,
                            ))
                        })
                        .when_some(copy_text, |el, txt| {
                            el.child(parts::ghost(
                                "inspect-copy",
                                "Copy",
                                Action::Copy(txt),
                                on_action,
                            ))
                        }),
                )
                .when_some(f.plan_of.clone(), |el, sid| {
                    el.child(div().pt_1().child(parts::plain(
                        "inspect-session",
                        "Open linked session →",
                        Action::OpenWork(sid),
                        on_action,
                    )))
                })
                .when(
                    hist.is_some_and(|h| h.is_plan) && !start_providers.is_empty(),
                    |el| {
                        let plan_progress = hist.and_then(|h| h.plan_progress.clone());
                        let prompt = desktop_model::work::plan_start_prompt(&full);
                        el.child(
                            v_flex()
                                .mt_1()
                                .p(px(10.))
                                .gap_2()
                                .rounded(brand::RADIUS_ROW)
                                .bg(c(pal.ground))
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .items_center()
                                        .child(parts::heading("Start this plan", pal))
                                        .when_some(plan_progress, |row, pp| {
                                            row.child(PlanBar::new(pp.done, pp.total, 48., true))
                                        })
                                        .child(div().flex_1())
                                        .child(parts::ghost(
                                            "inspect-copy-plan-prompt",
                                            "Copy prompt",
                                            Action::Copy(prompt),
                                            on_action,
                                        )),
                                )
                                .child(
                                    h_flex().gap_1().flex_wrap().children(
                                        start_providers.iter().enumerate().map(
                                            |(i, (word, label))| {
                                                let cb = on_action.clone();
                                                let pid = project.id.clone();
                                                let rel = f.path.clone();
                                                let prov = word.clone();
                                                h_flex()
                                                    .id(("start-plan-prov", i))
                                                    .h(px(26.))
                                                    .px(px(8.))
                                                    .gap(px(5.))
                                                    .items_center()
                                                    .rounded(brand::RADIUS_CONTROL)
                                                    .bg(c(pal.surface))
                                                    .cursor_pointer()
                                                    .hover(|st| st.bg(c(pal.surface_2)))
                                                    .text_size(px(11.5))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(c(pal.ink))
                                                    .on_click(move |_, window, cx| {
                                                        cb.emit(
                                                            Action::StartPlanWithProvider {
                                                                project: pid.clone(),
                                                                file_path: rel.clone(),
                                                                provider: prov.clone(),
                                                            },
                                                            window,
                                                            cx,
                                                        )
                                                    })
                                                    .child(ProviderIcon::new(word.clone(), 12.))
                                                    .child(label.clone())
                                            },
                                        ),
                                    ),
                                )
                                .children(o.start_options.iter().enumerate().map(|(i, opt)| {
                                    let field = model_fields[i].take();
                                    parts::launch_options(
                                        "inspect", opt, true, field, pal, on_action,
                                    )
                                })),
                        )
                    },
                )
                .when(!other_projects.is_empty() && project.enabled, |el| {
                    el.child(
                        v_flex()
                            .mt_1()
                            .gap_1()
                            .child(
                                h_flex()
                                    .gap_1()
                                    .items_center()
                                    .flex_wrap()
                                    .child(parts::quiet("Move to:", pal))
                                    .children(other_projects.iter().enumerate().map(
                                        |(i, (pid, pname))| {
                                            let cb = on_action.clone();
                                            let from_p = project.id.clone();
                                            let fid = f.id.clone();
                                            let to_p = pid.clone();
                                            h_flex()
                                                .id(("move-file-to-proj", i))
                                                .h(px(23.))
                                                .px(px(7.))
                                                .gap(px(4.))
                                                .items_center()
                                                .rounded(brand::RADIUS_CONTROL)
                                                .bg(c(pal.ground))
                                                .cursor_pointer()
                                                .hover(|st| st.bg(c(pal.surface_2)))
                                                .text_size(px(11.))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(c(pal.ink))
                                                .on_click(move |_, window, cx| {
                                                    cb.emit(
                                                        Action::MoveProjectFile {
                                                            from_project: from_p.clone(),
                                                            file: fid.clone(),
                                                            to_project: to_p.clone(),
                                                        },
                                                        window,
                                                        cx,
                                                    )
                                                })
                                                .child(UiIcon::muted("project", 11.))
                                                .child(pname.clone())
                                        },
                                    )),
                            )
                            .when_some(file_move_error, |box_el, err| {
                                box_el.child(parts::banner("file-move-error", err, Tone::Stop, pal))
                            }),
                    )
                })
                .child(
                    h_flex()
                        .pt_1()
                        .gap_2()
                        .items_center()
                        .flex_wrap()
                        .child(
                            h_flex()
                                .gap(px(2.))
                                .p(px(2.))
                                .rounded(brand::RADIUS_CONTROL)
                                .bg(c(pal.ground))
                                .border_1()
                                .border_color(c(pal.line))
                                .child(tab_btn(
                                    "inspect-tab-content",
                                    "Content".into(),
                                    InspectorTab::Content,
                                ))
                                .child(tab_btn(
                                    "inspect-tab-versions",
                                    versions_label,
                                    InspectorTab::Versions,
                                )),
                        )
                        .when(active_tab == InspectorTab::Content && is_markdown, |row| {
                            row.child(div().flex_1()).child(format_switch(
                                active_format,
                                "inspect-fmt",
                                pal,
                                on_action,
                            ))
                        }),
                ),
        )
        .child(
            div()
                .id("file-inspector-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p_3()
                .child(tab_body),
        )
        .into_any_element()
}

/// What is being added to the project, and why the last file wasn't.
fn add_lines(a: &desktop_model::media::AddFileProps, pal: &Palette) -> Option<AnyElement> {
    if a.adding.is_none() && a.said.is_none() {
        return None;
    }
    Some(
        v_flex()
            .px_4()
            .py_2()
            .gap_1()
            .border_b_1()
            .border_color(c(pal.line))
            .when_some(a.adding.clone(), |el, t| el.child(parts::quiet(t, pal)))
            .when_some(a.said.clone(), |el, t| {
                el.child(parts::banner("add-file-said", &t, Tone::Stop, pal))
            })
            .into_any_element(),
    )
}

/// Full-window distraction-free reader opened by double-clicking a file or pressing Full screen.
pub fn render_fullscreen_file(
    o: &OpenProjectProps,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> Option<AnyElement> {
    let f = o.selected_file.as_ref()?;
    let h = o.history.as_ref()?;
    if !h.full_screen {
        return None;
    }
    let project = &o.project;
    let s = pal.signal(f.tone);
    let full = desktop_model::files::full_path(&project.folder, &f.path);
    let active_tab = h.tab;
    let active_format = h.format;
    let is_markdown = h.content.is_markdown;
    let version_count = h.versions.len();
    let here = f.stored.as_ref().is_none_or(|st| st.here);
    let copy_text = h.content.text.clone().filter(|_| {
        f.stored
            .as_ref()
            .is_none_or(|st| st.text || st.kind.is_none())
    });
    let start_providers = &o.start_providers;

    let tab_btn = |id: &'static str, label: String, tab: InspectorTab| {
        let selected = active_tab == tab;
        let cb = on_action.clone();
        div()
            .id(id)
            .px_2()
            .py(px(3.))
            .rounded(brand::RADIUS_CONTROL)
            .cursor_pointer()
            .text_size(brand::TEXT_12)
            .when(selected, |el| {
                el.bg(c(pal.surface_2))
                    .text_color(c(pal.ink))
                    .font_weight(FontWeight::MEDIUM)
            })
            .when(!selected, |el| {
                el.text_color(c(pal.ink_2))
                    .hover(|st| st.text_color(c(pal.ink)))
            })
            .on_click(move |_, window, cx| cb.emit(Action::SetInspectorTab(tab), window, cx))
            .child(label)
    };

    let versions_label = if version_count > 0 {
        format!("Versions ({version_count})")
    } else {
        "Versions".into()
    };

    let body: AnyElement = match active_tab {
        InspectorTab::Content => {
            let max_width = if is_markdown && active_format == ContentFormat::Rendered {
                px(840.)
            } else {
                px(1040.)
            };
            div()
                .w_full()
                .max_w(max_width)
                .mx_auto()
                .px(if is_markdown && active_format == ContentFormat::Rendered {
                    px(40.)
                } else {
                    px(24.)
                })
                .py(if is_markdown && active_format == ContentFormat::Rendered {
                    px(32.)
                } else {
                    px(20.)
                })
                .child(
                    crate::media::file_view(f, &project.id, true, pal, on_action).unwrap_or_else(
                        || content_viewer(&h.file, &h.content, active_format, true, pal),
                    ),
                )
                .into_any_element()
        }
        InspectorTab::Versions => div()
            .w_full()
            .max_w(px(720.))
            .mx_auto()
            .px_6()
            .py_5()
            .child(versions_list(Some(h), &project.id, true, pal, on_action))
            .into_any_element(),
    };

    let close_cb = on_action.clone();
    let show_plan_strip = (h.is_plan && !start_providers.is_empty()) || f.plan_of.is_some();

    Some(
        v_flex()
            .id("file-fullscreen")
            .test_support()
            .role(Role::Dialog)
            .aria_label(SharedString::from(format!("Full screen: {}", f.path)))
            .absolute()
            .inset_0()
            .bg(c(pal.ground))
            .on_click(|_, _, cx| cx.stop_propagation())
            // Top bar
            .child(
                h_flex()
                    .px_4()
                    .py_2()
                    .gap_3()
                    .items_center()
                    .bg(c(pal.surface))
                    .border_b_1()
                    .border_color(c(pal.line))
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_2()
                            .items_center()
                            .overflow_hidden()
                            .child(div().flex_none().child(parts::ghost(
                                "fullscreen-back",
                                "← Back",
                                Action::SetFileFullScreen(false),
                                on_action,
                            )))
                            .child(div().w(px(1.)).h(px(16.)).flex_none().bg(c(pal.line)))
                            .child(ProjectBadge::new(project.name.clone(), 20.))
                            .child(parts::mono(f.path.clone(), pal).min_w_0().truncate())
                            .child(
                                div()
                                    .flex_none()
                                    .px(px(6.))
                                    .py(px(1.))
                                    .rounded(brand::RADIUS_CONTROL)
                                    .bg(c(s.wash))
                                    .text_color(c(s.text))
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(f.word.clone()),
                            )
                            .when(!f.visibility.is_empty(), |el| {
                                el.child(
                                    div()
                                        .flex_none()
                                        .child(parts::quiet(f.visibility.clone(), pal)),
                                )
                            })
                            .child(
                                div()
                                    .flex_none()
                                    .child(parts::quiet(format!("{} · {}", f.size, f.when), pal)),
                            ),
                    )
                    .child(
                        h_flex()
                            .flex_none()
                            .gap_2()
                            .items_center()
                            .child(
                                h_flex()
                                    .gap(px(2.))
                                    .p(px(2.))
                                    .rounded(brand::RADIUS_CONTROL)
                                    .bg(c(pal.ground))
                                    .border_1()
                                    .border_color(c(pal.line))
                                    .child(tab_btn(
                                        "fullscreen-tab-content",
                                        "Content".into(),
                                        InspectorTab::Content,
                                    ))
                                    .child(tab_btn(
                                        "fullscreen-tab-versions",
                                        versions_label,
                                        InspectorTab::Versions,
                                    )),
                            )
                            .when(active_tab == InspectorTab::Content && is_markdown, |el| {
                                el.child(format_switch(
                                    active_format,
                                    "fullscreen-fmt",
                                    pal,
                                    on_action,
                                ))
                            })
                            .when_some(copy_text, |el, txt| {
                                el.child(parts::ghost(
                                    "fullscreen-copy",
                                    "Copy",
                                    Action::Copy(txt),
                                    on_action,
                                ))
                            })
                            .when(here, |el| {
                                el.child(parts::plain(
                                    "fullscreen-open",
                                    "Open",
                                    Action::OpenPath(full.clone()),
                                    on_action,
                                ))
                                .child(parts::ghost(
                                    "fullscreen-reveal",
                                    "Show in Finder",
                                    Action::RevealPath(full.clone()),
                                    on_action,
                                ))
                            })
                            .child(
                                div()
                                    .id("fullscreen-close")
                                    .test_support()
                                    .role(Role::Button)
                                    .aria_label("Exit full screen")
                                    .size(px(26.))
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .justify_center()
                                    .rounded(brand::RADIUS_CONTROL)
                                    .cursor_pointer()
                                    .hover(|st| st.bg(c(pal.surface_2)))
                                    .on_click(move |_, window, cx| {
                                        close_cb.emit(Action::SetFileFullScreen(false), window, cx)
                                    })
                                    .child(UiIcon::muted("minimize", 13.)),
                            ),
                    ),
            )
            // Optional compact plan actions strip
            .when(show_plan_strip, |el| {
                let prompt = desktop_model::work::plan_start_prompt(&full);
                el.child(
                    h_flex()
                        .px_5()
                        .py_2()
                        .gap_3()
                        .items_center()
                        .flex_wrap()
                        .bg(c(pal.surface))
                        .border_b_1()
                        .border_color(c(pal.line))
                        .when_some(h.plan_progress.clone(), |row, pp| {
                            row.child(PlanBar::new(pp.done, pp.total, 64., true))
                        })
                        .when(h.is_plan && !start_providers.is_empty(), |row| {
                            row.child(parts::quiet("Start plan:", pal))
                                .children(start_providers.iter().enumerate().map(
                                    |(i, (word, label))| {
                                        let cb = on_action.clone();
                                        let pid = project.id.clone();
                                        let rel = f.path.clone();
                                        let prov = word.clone();
                                        h_flex()
                                            .id(("fs-start-plan-prov", i))
                                            .h(px(25.))
                                            .px(px(8.))
                                            .gap(px(5.))
                                            .items_center()
                                            .rounded(brand::RADIUS_CONTROL)
                                            .bg(c(pal.ground))
                                            .border_1()
                                            .border_color(c(pal.line))
                                            .cursor_pointer()
                                            .hover(|st| st.bg(c(pal.surface_2)))
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(c(pal.ink))
                                            .on_click(move |_, window, cx| {
                                                cb.emit(
                                                    Action::StartPlanWithProvider {
                                                        project: pid.clone(),
                                                        file_path: rel.clone(),
                                                        provider: prov.clone(),
                                                    },
                                                    window,
                                                    cx,
                                                )
                                            })
                                            .child(ProviderIcon::new(word.clone(), 12.))
                                            .child(label.clone())
                                    },
                                ))
                                .child(parts::ghost(
                                    "fs-copy-plan-prompt",
                                    "Copy prompt",
                                    Action::Copy(prompt),
                                    on_action,
                                ))
                        })
                        .child(div().flex_1())
                        .when_some(f.plan_of.clone(), |row, sid| {
                            row.child(parts::plain(
                                "fs-inspect-session",
                                "Open linked session →",
                                Action::OpenWork(sid),
                                on_action,
                            ))
                        }),
                )
            })
            // Scrollable document body
            .child(
                div()
                    .id("fullscreen-file-scroll")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .bg(c(pal.ground))
                    .child(body),
            )
            .into_any_element(),
    )
}

fn repo_detail_row(
    r: &ProjectRepoProps,
    project_id: &str,
    other_projects: &[(String, String)],
    available_teams: &[(String, String)],
    enabled: bool,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let ok = pal.signal(Tone::Ok);
    let wait = pal.signal(Tone::Wait);
    let is_cloud_only = !r.has_local_checkout && r.home_label == "Team";
    let mode_sig = if !r.cloud_agents.is_empty() || is_cloud_only {
        wait
    } else {
        ok
    };
    let is_team_repo = r.team_id.is_some();
    let has_actions = r.cloud_keys_url.is_some()
        || (enabled
            && (!other_projects.is_empty()
                || r.can_unlink
                || (!is_team_repo && !available_teams.is_empty())
                || (is_team_repo && r.has_local_checkout)));
    v_flex()
        .id(SharedString::from(format!("proj-repo-detail-{}", r.id)))
        .w_full()
        .p(px(14.))
        .gap_2()
        .rounded(brand::RADIUS_PANEL)
        .bg(c(pal.surface))
        .child(
            h_flex()
                .gap_3()
                .items_center()
                .child(
                    div()
                        .size(px(32.))
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .rounded(brand::RADIUS_ROW)
                        .bg(brand::avatar_well(pal.dark))
                        .child(UiIcon::new(
                            if is_cloud_only {
                                "cloud"
                            } else if r.is_git {
                                "repo"
                            } else {
                                "folder"
                            },
                            15.,
                        )),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .flex_wrap()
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
                                        .bg(c(mode_sig.wash))
                                        .text_color(c(mode_sig.text))
                                        .text_size(px(11.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .child(r.mode_tag.clone()),
                                )
                                .child(
                                    div()
                                        .px(px(6.))
                                        .py(px(1.))
                                        .rounded(brand::RADIUS_CONTROL)
                                        .bg(c(pal.surface_2))
                                        .text_color(c(pal.ink_2))
                                        .text_size(px(11.))
                                        .child(r.home_label.clone()),
                                ),
                        )
                        .when_some(r.remote.clone(), |el, rem| {
                            el.child(parts::mono(rem, pal).truncate())
                        }),
                ),
        )
        // Local checkouts / worktrees rolled up cleanly under this canonical repository
        .when(!r.checkouts.is_empty(), |el| {
            el.child(
                v_flex()
                    .pl(px(44.))
                    .gap(px(4.))
                    .children(r.checkouts.iter().enumerate().map(|(idx, path)| {
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(UiIcon::muted("folder", 12.))
                            .child(parts::mono(path.clone(), pal).flex_1().min_w_0().truncate())
                            .child(parts::ghost(
                                SharedString::from(format!("reveal-checkout-{}-{idx}", r.id)),
                                "Reveal",
                                Action::RevealPath(path.clone()),
                                on_action,
                            ))
                    })),
            )
        })
        .when(r.checkouts.is_empty() && is_cloud_only, |el| {
            el.child(
                div().pl(px(44.)).child(parts::quiet(
                    "Not cloned on this computer — remote teammates and cloud sessions still report here.",
                    pal,
                )),
            )
        })
        .when(!r.cloud_agents.is_empty(), |el| {
            el.child(
                h_flex()
                    .pl(px(44.))
                    .gap_2()
                    .items_center()
                    .child(UiIcon::muted("cloud", 12.))
                    .child(parts::quiet(
                        format!("Cloud hooks active: {}", r.cloud_agents.join(", ")),
                        pal,
                    )),
            )
        })
        .when(has_actions, |el| {
            el.child(
                h_flex()
                    .pl(px(44.))
                    .pt_1()
                    .gap_2()
                    .items_center()
                    .flex_wrap()
                    .when_some(r.cloud_keys_url.clone(), |row, url| {
                        row.child(parts::plain(
                            SharedString::from(format!("repo-cloud-keys-{}", r.id)),
                            "Cloud Keys ↗",
                            Action::OpenUrl(url),
                            on_action,
                        ))
                    })
                    .when(enabled && !is_cloud_only && !other_projects.is_empty(), |row| {
                        row.children(other_projects.iter().take(3).map(|(pid, pname)| {
                            parts::ghost(
                                SharedString::from(format!("move-repo-{}-to-{pid}", r.id)),
                                format!("Move to {pname}"),
                                Action::MoveRepoProject {
                                    repo: r.id.clone(),
                                    from_project: project_id.to_owned(),
                                    to_project: pid.clone(),
                                },
                                on_action,
                            )
                        }))
                    })
                    .when(enabled && !is_team_repo && !available_teams.is_empty(), |row| {
                        row.children(available_teams.iter().map(|(tid, tname)| {
                            parts::ghost(
                                SharedString::from(format!("join-repo-{}-to-{tid}", r.id)),
                                format!("Share with {tname}"),
                                Action::JoinRepoTeam {
                                    repo: r.id.clone(),
                                    team: tid.clone(),
                                },
                                on_action,
                            )
                        }))
                    })
                    .when(enabled && is_team_repo && r.has_local_checkout, |row| {
                        row.child(parts::ghost(
                            SharedString::from(format!("leave-repo-{}", r.id)),
                            "Keep local only",
                            Action::LeaveRepoTeam(r.id.clone()),
                            on_action,
                        ))
                    })
                    .when(enabled && r.can_unlink, |row| {
                        row.child(parts::ghost(
                            SharedString::from(format!("unlink-repo-{}", r.id)),
                            "Unlink",
                            Action::UnlinkRepoProject(r.id.clone()),
                            on_action,
                        ))
                    }),
            )
        })
        .when_some(r.moving.clone(), |el, line| {
            el.child(div().pl(px(44.)).child(crate::settings::moving_line(
                &format!("repo-moving-{}", r.id),
                &line,
                pal,
            )))
        })
        .when_some(r.refused.clone(), |el, why| {
            el.child(div().pl(px(44.)).child(parts::banner(
                &format!("repo-refused-{}", r.id),
                &why,
                Tone::Stop,
                pal,
            )))
        })
        .when_some(r.cloud_ended.clone(), |el, why| {
            el.child(div().pl(px(44.)).child(parts::banner(
                &format!("repo-cloud-ended-{}", r.id),
                &why,
                Tone::Warn,
                pal,
            )))
        })
        .into_any_element()
}

fn opened(
    o: &OpenProjectProps,
    pal: &Palette,
    slots: &mut UiSlots,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let p = &o.project;
    let id = p.id.clone();
    let s = pal.signal(p.tone);
    let live = activity_suffix(p.active_writing, p.active_reading);
    let workspace = p.team_name.as_deref().unwrap_or(if p.is_local_only {
        "Local only"
    } else {
        "Team"
    });

    let mode_btn = |label: &'static str, mode: FilesViewMode| {
        let cb = on_action.clone();
        Button::new(SharedString::from(format!("files-mode-{label}")))
            .ghost()
            .xsmall()
            .label(label)
            .selected(o.view_mode == mode)
            .on_click(move |_, window, cx| cb.emit(Action::SetFilesViewMode(mode), window, cx))
    };

    let subtab_btn =
        |tab_id: &'static str, icon_name: &'static str, label: String, tab: ProjectTab| {
            let active = o.tab == tab;
            let cb = on_action.clone();
            h_flex()
                .id(tab_id)
                .h(px(38.))
                .gap(px(6.))
                .items_center()
                .cursor_pointer()
                .border_b_2()
                .border_color(if active { c(pal.ink) } else { c(pal.ground) })
                .text_size(brand::TEXT_12)
                .font_weight(FontWeight::MEDIUM)
                .text_color(if active { c(pal.ink) } else { c(pal.ink_2) })
                .hover(|st| st.text_color(c(pal.ink)))
                .on_click(move |_, window, cx| cb.emit(Action::SetProjectTab(tab), window, cx))
                .child(if active {
                    UiIcon::new(icon_name, 13.)
                } else {
                    UiIcon::muted(icon_name, 13.)
                })
                .child(label)
        };

    let search_slot = slots.try_take("file-search").unwrap_or_else(|| {
        div()
            .w(px(164.))
            .h(px(27.))
            .px_2()
            .flex()
            .items_center()
            .rounded(brand::RADIUS_CONTROL)
            .bg(c(pal.surface))
            .text_size(brand::TEXT_12)
            .text_color(c(if o.search.is_empty() {
                pal.ink_3
            } else {
                pal.ink
            }))
            .child(if o.search.is_empty() {
                "Filter files…".to_owned()
            } else {
                o.search.clone()
            })
            .into_any_element()
    });

    let list_body: AnyElement = if let Some(empty) = &o.empty {
        v_flex()
            .p_6()
            .items_center()
            .gap_2()
            .child(parts::quiet(empty.clone(), pal).text_center())
            .child(
                h_flex()
                    .gap_2()
                    .child(parts::primary(
                        "empty-new-plan",
                        "+ New plan",
                        Action::OpenNewPlan(Some(id.clone()), None),
                        on_action,
                    ))
                    .child(parts::plain(
                        "empty-new-file",
                        "+ New file",
                        Action::OpenNewFile,
                        on_action,
                    )),
            )
            .into_any_element()
    } else {
        match o.view_mode {
            FilesViewMode::Tree => v_flex()
                .w_full()
                .py_1()
                .children(
                    o.tree
                        .iter()
                        .map(|r| tree_row(r, &id, o.space.team, pal, on_action)),
                )
                .into_any_element(),
            FilesViewMode::Attention => {
                if o.attention.is_empty() {
                    div()
                        .p_6()
                        .child(parts::quiet("All files are up to date.", pal))
                        .into_any_element()
                } else {
                    v_flex()
                        .w_full()
                        .children(
                            o.attention
                                .iter()
                                .map(|f| flat_file_row(f, &id, pal, on_action)),
                        )
                        .into_any_element()
                }
            }
            FilesViewMode::Recent => v_flex()
                .w_full()
                .children(
                    o.recent
                        .iter()
                        .map(|f| flat_file_row(f, &id, pal, on_action)),
                )
                .into_any_element(),
            FilesViewMode::Deleted => deleted_files(&o.space, pal, on_action),
        }
    };
    let list_body = v_flex()
        .w_full()
        .child(space_panel(&o.space, pal, on_action))
        .child(list_body)
        .into_any_element();

    let tab_body: AnyElement = match o.tab {
        ProjectTab::Docs => div()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(
                h_resizable("files-docs-split")
                    .child(
                        resizable_panel()
                            .size_range(px(220.)..Pixels::MAX)
                            .child(
                                v_flex()
                                    .size_full()
                                    .min_w_0()
                                    .child(
                                        h_flex()
                                            .px_4()
                                            .py_2()
                                            .gap_2()
                                            .items_center()
                                            .flex_wrap()
                                            .border_b_1()
                                            .border_color(c(pal.line))
                                            .child(
                                                h_flex()
                                                    .p(px(3.))
                                                    .gap(px(2.))
                                                    .rounded(brand::RADIUS_ROW)
                                                    .bg(c(pal.surface))
                                                    .child(mode_btn("Tree", FilesViewMode::Tree))
                                                    .child(mode_btn(
                                                        "Attention",
                                                        FilesViewMode::Attention,
                                                    ))
                                                    .child(mode_btn(
                                                        "Recent",
                                                        FilesViewMode::Recent,
                                                    ))
                                                    .when(o.space.team, |el| {
                                                        el.child(mode_btn(
                                                            "Deleted",
                                                            FilesViewMode::Deleted,
                                                        ))
                                                    }),
                                            )
                                            .child(div().flex_1())
                                            .child(search_slot)
                                            .child(parts::primary(
                                                "open-new-plan",
                                                "+ New plan",
                                                Action::OpenNewPlan(Some(id.clone()), None),
                                                on_action,
                                            ))
                                            .child(parts::plain(
                                                "open-new-file",
                                                "+ New file",
                                                Action::OpenNewFile,
                                                on_action,
                                            ))
                                            .child(
                                                parts::plain(
                                                    "open-add-file",
                                                    "Add a file…",
                                                    Action::PickProjectFile,
                                                    on_action,
                                                )
                                                .disabled(!o.add.enabled),
                                            ),
                                    )
                                    .children(add_lines(&o.add, pal))
                                    .child(
                                        div()
                                            .id("tree-scroll")
                                            .flex_1()
                                            .min_h_0()
                                            .overflow_y_scroll()
                                            .when(o.add.enabled, |el| {
                                                let cb = on_action.clone();
                                                el.on_drop(move |paths: &ExternalPaths, window, cx| {
                                                    let paths = paths
                                                        .paths()
                                                        .iter()
                                                        .map(|p| p.to_string_lossy().into_owned())
                                                        .collect();
                                                    cb.emit(Action::PutProjectFiles(paths), window, cx)
                                                })
                                            })
                                            .child(list_body),
                                    ),
                            ),
                    )
                    .child(
                        resizable_panel()
                            .size(px(420.))
                            .size_range(px(260.)..Pixels::MAX)
                            .fixed()
                            .child(inspector(o, pal, slots, on_action)),
                    ),
            )
            .into_any_element(),
        ProjectTab::Sessions => div()
            .id("project-sessions-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .py_3()
            .child(if o.sessions.is_empty() {
                div()
                    .px_5()
                    .py_6()
                    .child(parts::quiet(
                        format!("No live or recent sessions in {} yet.", p.name),
                        pal,
                    ))
                    .into_any_element()
            } else {
                v_flex()
                    .w_full()
                    .gap(px(2.))
                    .children(
                        o.sessions
                            .iter()
                            .map(|r| crate::now::row(r, pal, on_action)),
                    )
                    .into_any_element()
            })
            .into_any_element(),
        ProjectTab::Repositories => div()
            .id("project-repos-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_5()
            .child(
                v_flex()
                    .max_w(px(760.))
                    .gap_4()
                    .child(
                        h_flex()
                            .items_center()
                            .justify_between()
                            .child(
                                v_flex()
                                    .gap(px(2.))
                                    .child(parts::title("Linked repositories", pal))
                                    .child(parts::quiet(
                                        format!(
                                            "Agents working in any repository below read and write shared plans in {}.",
                                            p.name
                                        ),
                                        pal,
                                    )),
                            )
                            .child(parts::primary(
                                "repos-tab-link",
                                "+ Add from disk…",
                                Action::OpenAddRepoForProject(p.id.clone()),
                                on_action,
                            )),
                    )
                    .when(p.team_id.is_some(), |el| {
                        let input = slots.try_take("github-address").unwrap_or_else(|| parts::quiet("owner/repository or GitHub URL", pal).into_any_element());
                        el.child(h_flex().items_center().gap_2()
                            .child(div().flex_1().min_w_0().child(input))
                            .child(parts::plain("link-github", o.github_from.as_ref().map_or_else(|| "Link GitHub repository".to_owned(), |name| format!("Move from {name}")),
                                Action::LinkGithub, on_action).disabled(o.github_busy || o.github_address.trim().is_empty())))
                            .when_some(o.github_from.clone(), |el, name| el.child(parts::quiet(
                                format!("Already linked to {name}. Moving it changes which files its agents can access."), pal)))
                            .when_some(o.github_error.clone(), |el, error| el.child(parts::banner("github-link-error", &error, Tone::Stop, pal)))
                    })
                    .when(p.team_id.is_none(), |el| el.child(parts::quiet(
                        "Add a local clone from disk, or share this project to link a GitHub URL.", pal)))
                    .when_some(o.repo_manage_error.clone(), |el, err| {
                        el.child(parts::banner("repo-manage-error", &err, Tone::Stop, pal))
                    })
                    .child(if p.repo_details.is_empty() {
                        div()
                            .py_4()
                            .child(parts::quiet("No repositories linked to this project yet.", pal))
                            .into_any_element()
                    } else {
                        v_flex()
                            .gap_2()
                            .children(p.repo_details.iter().map(|r| {
                                repo_detail_row(
                                    r,
                                    &p.id,
                                    &o.other_projects,
                                    &o.available_teams,
                                    p.enabled,
                                    pal,
                                    on_action,
                                )
                            }))
                            .into_any_element()
                    })
                    .when(!o.linkable_repos.is_empty(), |el| {
                        el.child(
                            v_flex()
                                .pt_2()
                                .gap_2()
                                .child(parts::heading("Available on this computer", pal))
                                .child(parts::quiet(
                                    format!(
                                        "Link an existing repository directly into {} in one click.",
                                        p.name
                                    ),
                                    pal,
                                ))
                                .child(v_flex().gap_2().children(
                                    o.linkable_repos.iter().enumerate().map(|(idx, lr)| {
                                        let badge = match &lr.current_project_name {
                                            Some(name) => format!("In {name}"),
                                            None => "Not in a project".into(),
                                        };
                                        h_flex()
                                            .id(("linkable-repo", idx))
                                            .p(px(12.))
                                            .gap_3()
                                            .items_center()
                                            .rounded(brand::RADIUS_PANEL)
                                            .bg(c(pal.surface))
                                            .child(UiIcon::muted(
                                                if lr.is_git { "repo" } else { "folder" },
                                                15.,
                                            ))
                                            .child(
                                                v_flex()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .gap(px(2.))
                                                    .child(
                                                        h_flex()
                                                            .gap_2()
                                                            .items_center()
                                                            .child(
                                                                div()
                                                                    .font_weight(FontWeight::MEDIUM)
                                                                    .text_color(c(pal.ink))
                                                                    .child(lr.name.clone()),
                                                            )
                                                            .child(
                                                                div()
                                                                    .px(px(6.))
                                                                    .py(px(1.))
                                                                    .rounded(brand::RADIUS_CONTROL)
                                                                    .bg(c(pal.surface_2))
                                                                    .text_size(px(11.))
                                                                    .text_color(c(pal.ink_2))
                                                                    .child(badge),
                                                            ),
                                                    )
                                                    .child(
                                                        parts::mono(lr.folder.clone(), pal)
                                                            .truncate(),
                                                    ),
                                            )
                                            .child(
                                                parts::plain(
                                                    SharedString::from(format!(
                                                        "quick-link-repo-{}",
                                                        lr.id
                                                    )),
                                                    format!("+ Link to {}", p.name),
                                                    Action::LinkExistingRepo {
                                                        repo: lr.id.clone(),
                                                        from_project: lr.current_project_id.clone(),
                                                        to_project: p.id.clone(),
                                                    },
                                                    on_action,
                                                )
                                                .disabled(!p.enabled),
                                            )
                                    }),
                                )),
                        )
                    })
                    .child(
                        v_flex()
                            .pt_2()
                            .gap_2()
                            .child(parts::heading("Shared project files location", pal))
                            .child(
                                h_flex()
                                    .p(px(12.))
                                    .gap_3()
                                    .items_center()
                                    .rounded(brand::RADIUS_PANEL)
                                    .bg(c(pal.surface))
                                    .child(ProjectBadge::new(p.name.clone(), 24.))
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .child(
                                                div()
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .child(p.name.clone()),
                                            )
                                            .child(parts::mono(p.folder.clone(), pal).truncate()),
                                    )
                                    .child(parts::ghost(
                                        "repos-open-proj-folder",
                                        "Open folder",
                                        Action::OpenPath(p.folder.clone()),
                                        on_action,
                                    )),
                            ),
                    )
                    .child({
                        let stop = pal.signal(Tone::Stop);
                        v_flex()
                            .pt_2()
                            .gap_2()
                            .child(parts::heading("Remove project", pal))
                            .when(!o.confirm_delete, |el| {
                                el.child(
                                    h_flex()
                                        .p(px(12.))
                                        .gap_3()
                                        .items_center()
                                        .rounded(brand::RADIUS_PANEL)
                                        .bg(c(pal.surface))
                                        .child(
                                            v_flex()
                                                .flex_1()
                                                .min_w_0()
                                                .gap(px(2.))
                                                .child(parts::body(
                                                    format!("Remove {} from this computer", p.name),
                                                    pal,
                                                ))
                                                .child(parts::quiet(
                                                    "Unlinks repositories and removes this project's shared docs folder. Your git repositories and sessions stay untouched.",
                                                    pal,
                                                )),
                                        )
                                        .child(
                                            parts::plain(
                                                "ask-delete-project",
                                                "Remove project…",
                                                Action::AskDeleteProject(p.id.clone()),
                                                on_action,
                                            )
                                            .disabled(!p.enabled),
                                        ),
                                )
                            })
                            .when(o.confirm_delete, |el| {
                                let cancel_cb = on_action.clone();
                                let confirm_cb = on_action.clone();
                                let pid = p.id.clone();
                                el.child(
                                    v_flex()
                                        .p(px(14.))
                                        .gap_3()
                                        .rounded(brand::RADIUS_PANEL)
                                        .bg(c(stop.wash))
                                        .child(
                                            div()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(c(stop.text))
                                                .child(format!("Remove project {}?", p.name)),
                                        )
                                        .child(parts::quiet(
                                            if p.is_local_only {
                                                format!(
                                                    "This removes {} and its shared files folder ({}). Your linked git repositories and sessions stay untouched.",
                                                    p.name, p.folder
                                                )
                                            } else {
                                                format!(
                                                    "This removes {} from this computer (your git repositories stay untouched). To delete it for the whole team, open it in the web dashboard.",
                                                    p.name
                                                )
                                            },
                                            pal,
                                        ))
                                        .when_some(o.delete_error.clone(), |b, err| {
                                            b.child(parts::banner(
                                                "delete-project-error",
                                                &err,
                                                Tone::Stop,
                                                pal,
                                            ))
                                        })
                                        .child(
                                            h_flex()
                                                .gap_2()
                                                .items_center()
                                                .flex_wrap()
                                                .child(
                                                    Button::new("confirm-delete-project")
                                                        .primary()
                                                        .small()
                                                        .label(format!("Yes, remove {}", p.name))
                                                        .loading(o.delete_busy)
                                                        .disabled(o.delete_busy || !p.enabled)
                                                        .on_click(move |_, window, cx| {
                                                            confirm_cb.emit(
                                                                Action::ConfirmDeleteProject(
                                                                    pid.clone(),
                                                                ),
                                                                window,
                                                                cx,
                                                            )
                                                        }),
                                                )
                                                .child(
                                                    Button::new("cancel-delete-project")
                                                        .ghost()
                                                        .small()
                                                        .label("Cancel")
                                                        .on_click(move |_, window, cx| {
                                                            cancel_cb.emit(
                                                                Action::CancelDeleteProject,
                                                                window,
                                                                cx,
                                                            )
                                                        }),
                                                )
                                                .when_some(
                                                    o.project_web_url.clone(),
                                                    |row, url| {
                                                        row.child(parts::ghost(
                                                            "delete-project-web",
                                                            "Delete for team ↗",
                                                            Action::OpenUrl(url),
                                                            on_action,
                                                        ))
                                                    },
                                                ),
                                        ),
                                )
                            })
                    }),
            )
            .into_any_element(),
    };

    let team_project = p.team_id.is_some();
    let link_strip_cb = on_action.clone();
    v_flex()
        .size_full()
        // Header bar
        .child(
            h_flex()
                .px_5()
                .py_3()
                .gap_3()
                .items_center()
                .justify_between()
                .border_b_1()
                .border_color(c(pal.line))
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_2()
                        .items_center()
                        .overflow_hidden()
                        .child(
                            div().flex_none().child(parts::ghost(
                                "files-back",
                                "← Projects",
                                Action::ShowFiles,
                                on_action,
                            )),
                        )
                        .child(div().flex_none().child(parts::quiet("/", pal)))
                        .child(ProjectBadge::new(p.name.clone(), 22.))
                        .child(
                            div()
                                .id(SharedString::from(format!("project-{}", p.id)))
                                .test_support()
                                .role(Role::Group)
                                .aria_label(SharedString::from(format!(
                                    "{}: {}",
                                    p.name, p.sentence
                                )))
                                .flex_none()
                                .text_size(brand::TEXT_15)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c(pal.ink))
                                .child(p.name.clone()),
                        )
                        .child(
                            div()
                                .flex_none()
                                .px(px(6.))
                                .py(px(1.))
                                .rounded(brand::RADIUS_CONTROL)
                                .bg(c(pal.surface_2))
                                .text_size(px(11.))
                                .text_color(c(pal.ink_2))
                                .child(workspace.to_owned()),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .max_w(px(280.))
                                .truncate()
                                .px(px(6.))
                                .py(px(1.))
                                .rounded(brand::RADIUS_CONTROL)
                                .bg(c(s.wash))
                                .text_color(c(s.text))
                                .text_size(px(11.))
                                .font_weight(FontWeight::MEDIUM)
                                .child(p.sentence.clone()),
                        )
                        .when_some(live, |el, txt| {
                            el.child(div().flex_none().child(parts::quiet(format!("· {txt}"), pal)))
                        }),
                )
                .child(
                    h_flex()
                        .flex_none()
                        .gap_2()
                        .items_center()
                        .child(parts::ghost(
                            SharedString::from(format!("open-folder-{}", p.id)),
                            "Open folder",
                            Action::OpenPath(p.folder.clone()),
                            on_action,
                        ))
                        .when(p.has_follow, |el| el.child(follow(p, on_action))),
                ),
        )
        // Option C: Visual Repository-Level Connection Strip
        .child(
            v_flex()
                .px_5()
                .py_3()
                .gap_2()
                .bg(c(pal.surface))
                .border_b_1()
                .border_color(c(pal.line))
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .flex_wrap()
                        .child(
                            div()
                                .w(px(92.))
                                .flex_none()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(c(pal.ink_3))
                                .child("Repositories"),
                        )
                        .children(p.repo_details.iter().map(|r| {
                            let cb = on_action.clone();
                            let icon_name = if !r.has_local_checkout && r.home_label == "Team" {
                                "cloud"
                            } else if r.is_git {
                                "repo"
                            } else {
                                "folder"
                            };
                            h_flex()
                                .id(SharedString::from(format!("strip-repo-{}", r.id)))
                                .h(px(26.))
                                .px(px(9.))
                                .gap(px(6.))
                                .items_center()
                                .rounded(brand::RADIUS_CONTROL)
                                .bg(c(pal.surface_2))
                                .cursor_pointer()
                                .hover(|st| st.opacity(0.86))
                                .on_click(move |_, window, cx| {
                                    cb.emit(
                                        Action::SetProjectTab(ProjectTab::Repositories),
                                        window,
                                        cx,
                                    )
                                })
                                .child(UiIcon::muted(icon_name, 13.))
                                .child(
                                    div()
                                        .text_size(brand::TEXT_12)
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(c(pal.ink))
                                        .child(r.name.clone()),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(c(pal.ink_3))
                                        .child(r.mode_tag.clone()),
                                )
                        }))
                        .child(
                            h_flex()
                                .id("strip-link-repo")
                                .h(px(26.))
                                .px(px(9.))
                                .gap(px(5.))
                                .items_center()
                                .rounded(brand::RADIUS_CONTROL)
                                .border_1()
                                .border_color(c(pal.line_strong))
                                .cursor_pointer()
                                .text_size(brand::TEXT_12)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(c(pal.ink_2))
                                .hover(|st| st.bg(c(pal.surface_2)).text_color(c(pal.ink)))
                                .on_click(move |_, window, cx| {
                                    link_strip_cb.emit(
                                        if team_project { Action::SetProjectTab(ProjectTab::Repositories) }
                                        else { Action::OpenAddRepoForProject(id.clone()) },
                                        window,
                                        cx,
                                    )
                                })
                                .child(UiIcon::muted("plus", 12.))
                                .child("Link repo"),
                        ),
                )
                .when(!p.shortcuts.is_empty(), |el| {
                    el.child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .flex_wrap()
                            .child(
                                div()
                                    .w(px(92.))
                                    .flex_none()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(c(pal.ink_3))
                                    .child("Also reads"),
                            )
                            .children(p.shortcuts.iter().map(|sc| {
                                h_flex()
                                    .h(px(25.))
                                    .px(px(8.))
                                    .gap(px(5.))
                                    .items_center()
                                    .rounded(brand::RADIUS_CONTROL)
                                    .bg(c(pal.surface_2))
                                    .child(UiIcon::muted("shortcut", 12.))
                                    .child(
                                        div()
                                            .text_size(brand::TEXT_12)
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(c(pal.ink))
                                            .child(sc.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(c(pal.ink_3))
                                            .child("read-only"),
                                    )
                            })),
                    )
                }),
        )
        // Option C: 3 Clean Project Sub-tabs
        .child(
            h_flex()
                .px_5()
                .gap_5()
                .items_center()
                .border_b_1()
                .border_color(c(pal.line))
                .child(subtab_btn(
                    "proj-subtab-docs",
                    "docs",
                    format!("Docs & Plans ({})", p.file_count),
                    ProjectTab::Docs,
                ))
                .child(subtab_btn(
                    "proj-subtab-sessions",
                    "sessions",
                    format!("Sessions ({})", o.sessions.len()),
                    ProjectTab::Sessions,
                ))
                .child(subtab_btn(
                    "proj-subtab-repos",
                    "repo",
                    format!("Repositories ({})", p.repo_count),
                    ProjectTab::Repositories,
                )),
        )
        .children(parts::look_line(&o.look, pal).map(|l| div().px_5().pt_2().child(l)))
        .child(tab_body)
        .into_any_element()
}

#[hot_ui::hot_ui]
pub fn render_files(
    props: &FilesProps,
    pal: &Palette,
    slots: &mut UiSlots,
    on_action: UiCallback<Action>,
    _window: &mut Window,
    _cx: &mut App,
) -> AnyElement {
    if let Some(o) = &props.open {
        return v_flex()
            .id("files")
            .size_full()
            .when(!props.needs.is_empty(), |el| {
                el.child(
                    v_flex()
                        .w_full()
                        .gap_2()
                        .px_5()
                        .pt_3()
                        .children(props.needs.iter().map(|n| need(n, pal, &on_action))),
                )
            })
            .when_some(crate::media::transfers(&props.transfers, pal), |el, t| {
                el.child(div().w_full().px_5().pt_3().child(t))
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(opened(o, pal, slots, &on_action)),
            )
            .when_some(props.undo.as_ref(), |el, u| {
                el.child(crate::now::undo_line(u, pal, &on_action))
            })
            .into_any_element();
    }

    let content: AnyElement = if props.look.loading {
        parts::loading_rows(3, pal)
    } else if let Some(e) = &props.empty {
        parts::empty(e, Action::OpenNewProject, pal, &on_action)
    } else {
        // Group projects by Workspace vs Local on this Mac whenever both exist.
        let mut sections: Vec<(String, Vec<&ProjectRowProps>)> = Vec::new();
        for p in &props.projects {
            let group_label = if p.is_local_only {
                "Local on this Mac".to_owned()
            } else {
                p.team_name.clone().unwrap_or_else(|| "Team".to_owned())
            };
            if let Some((_, items)) = sections.iter_mut().find(|(lbl, _)| *lbl == group_label) {
                items.push(p);
            } else {
                sections.push((group_label, vec![p]));
            }
        }
        sections.sort_by(|(a, _), (b, _)| {
            (a == "Local on this Mac")
                .cmp(&(b == "Local on this Mac"))
                .then_with(|| a.cmp(b))
        });
        let grouped = sections.len() > 1;
        let unlinked_count = props.local_only_repos.len();
        v_flex()
            .w_full()
            .px_5()
            .py_4()
            .gap_4()
            .when(props.look.stale_since.is_some(), |el| el.opacity(0.6))
            .when(grouped, |el| {
                el.children(sections.iter().map(|(label, items)| {
                    v_flex()
                        .w_full()
                        .gap_2()
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(parts::heading(label.clone(), pal))
                                .child(
                                    div()
                                        .text_size(brand::TEXT_12)
                                        .text_color(c(pal.ink_3))
                                        .child(items.len().to_string()),
                                ),
                        )
                        .children(
                            items
                                .iter()
                                .map(|p| project_card(p, true, pal, &on_action)),
                        )
                }))
            })
            .when(!grouped, |el| {
                el.children(
                    props
                        .projects
                        .iter()
                        .map(|p| project_card(p, false, pal, &on_action)),
                )
            })
            .when(unlinked_count > 0, |el| {
                let cb = on_action.clone();
                let label = if unlinked_count == 1 {
                    "1 unlinked repository on this Mac — manage in Settings → Repositories".into()
                } else {
                    format!(
                        "{unlinked_count} unlinked repositories on this Mac — manage in Settings → Repositories"
                    )
                };
                el.child(
                    h_flex()
                        .id("projects-open-settings-repos")
                        .pt_1()
                        .gap_2()
                        .items_center()
                        .cursor_pointer()
                        .text_size(brand::TEXT_12)
                        .text_color(c(pal.ink_3))
                        .hover(|st| st.text_color(c(pal.ink)))
                        .on_click(move |_, window, cx| {
                            cb.emit(Action::OpenSettingsRepositories, window, cx)
                        })
                        .child(UiIcon::muted("repo", 12.))
                        .child(label)
                        .child(UiIcon::muted("arrow-right", 12.)),
                )
            })
            .into_any_element()
    };

    v_flex()
        .id("files")
        .size_full()
        .child(
            h_flex()
                .px_5()
                .py_3()
                .gap_3()
                .items_center()
                .border_b_1()
                .border_color(c(pal.line))
                .child(parts::title("Projects", pal))
                .child(div().flex_1())
                .children(parts::look_line(&props.look, pal))
                .when_some(props.move_button.clone(), |el, label| {
                    el.child(parts::plain(
                        "projects-move-to-team",
                        label,
                        Action::OpenMoveList,
                        &on_action,
                    ))
                })
                .child(parts::primary(
                    "projects-new-project",
                    "+ New project",
                    Action::OpenNewProject,
                    &on_action,
                )),
        )
        .child(
            div()
                .id("files-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(
                    v_flex()
                        .w_full()
                        .when(!props.needs.is_empty(), |el| {
                            el.child(
                                v_flex()
                                    .w_full()
                                    .gap_2()
                                    .px_5()
                                    .pt_3()
                                    .children(props.needs.iter().map(|n| need(n, pal, &on_action))),
                            )
                        })
                        .when_some(crate::media::transfers(&props.transfers, pal), |el, t| {
                            el.child(div().w_full().px_5().pt_3().child(t))
                        })
                        .child(content),
                ),
        )
        .when_some(props.undo.as_ref(), |el, u| {
            el.child(crate::now::undo_line(u, pal, &on_action))
        })
        .into_any_element()
}
