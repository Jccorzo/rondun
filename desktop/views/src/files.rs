//! Projects & Project Files:
//! - Hub: clean 2-row project cards (workspace, status, live writing/reading count, linked repos)
//!   plus local-only repos and `+ Add repo`.
//! - Detail: compact 2-line header, split Folder Tree (`Tree | Attention | Recent` + search +
//!   `+ New file`), and right-hand File Inspector with local version history and Restore.

use desktop_model::files::{
    ContentProps, FileRowProps, FileTreeRowProps, FilesProps, FilesViewMode, HistoryProps,
    InspectorTab, NeedProps, OpenProjectProps, ProjectRowProps,
};
use desktop_model::props::Action;
use desktop_model::style::Tone;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, FontWeight, IntoElement, ParentElement as _, Role, SharedString, Styled as _,
    TestSupportExt as _, Window, div, prelude::*, px,
};

use crate::brand::{self, Palette, color as c};
use crate::hot_bridge::{UiCallback, UiSlots};
use crate::parts;
use crate::widgets::UiIcon;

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
                Action::ShareProject(n.project.clone(), team.clone()),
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
        .on_click(move |_, window, cx| cb.emit(Action::SetFollow(id.clone(), to), window, cx))
}

/// Clean 2-row project card on the Projects Hub.
fn project_card(p: &ProjectRowProps, pal: &Palette, on_action: &UiCallback<Action>) -> AnyElement {
    let s = pal.signal(p.tone);
    let cb = on_action.clone();
    let id = p.id.clone();
    let workspace =
        p.team_name
            .as_deref()
            .unwrap_or(if p.is_local_only { "Local" } else { "Team" });
    let mut relations = Vec::new();
    if !p.repositories.is_empty() {
        relations.push(format!("Repos: {}", p.repositories.join(", ")));
    }
    if !p.shortcuts.is_empty() {
        relations.push(format!("Reads: {}", p.shortcuts.join(", ")));
    }
    let files_str = if p.file_count == 1 {
        "1 file".to_owned()
    } else {
        format!("{} files", p.file_count)
    };
    relations.push(files_str);
    let relation_line = relations.join(" · ");
    let live = activity_suffix(p.active_writing, p.active_reading);

    v_flex()
        .id(SharedString::from(format!("project-card-{}", p.id)))
        .w_full()
        .gap_2()
        .px_4()
        .py_3()
        .rounded(brand::RADIUS_PANEL)
        .border_1()
        .border_color(c(pal.line))
        .hover(|st| st.border_color(c(pal.line_strong)))
        // Row 1: Name, workspace badge, status badge, quiet live session count, follow switch
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .child(
                    h_flex()
                        .id(SharedString::from(format!("project-{}", p.id)))
                        .test_support()
                        .role(Role::Button)
                        .aria_label(SharedString::from(format!("{}: {}", p.name, p.sentence)))
                        .gap_2()
                        .items_center()
                        .cursor_pointer()
                        .hover(|st| st.opacity(0.8))
                        .on_click(move |_, window, cx| {
                            cb.emit(Action::OpenProject(id.clone()), window, cx)
                        })
                        .child(UiIcon::new("folder", 15.))
                        .child(
                            div()
                                .text_size(brand::TEXT_15)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c(pal.ink))
                                .child(p.name.clone()),
                        ),
                )
                .child(
                    div()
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
                        .px(px(6.))
                        .py(px(1.))
                        .rounded(brand::RADIUS_CONTROL)
                        .bg(c(s.wash))
                        .text_color(c(s.text))
                        .text_size(px(11.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(p.sentence.clone()),
                )
                .when_some(live, |el, txt| el.child(parts::quiet(format!("· {txt}"), pal)))
                .child(div().flex_1())
                .when(p.has_follow, |el| el.child(follow(p, on_action))),
        )
        // Row 2: Linked repos + shortcuts + file count + Open folder action
        .child(
            h_flex()
                .gap_3()
                .items_center()
                .child(parts::quiet(relation_line, pal).flex_1().min_w_0().truncate())
                .child(parts::ghost(
                    SharedString::from(format!("open-folder-{}", p.id)),
                    "Open folder",
                    Action::OpenPath(p.folder.clone()),
                    on_action,
                )),
        )
        .when_some(p.follow_said.clone(), |el, said| {
            el.child(parts::banner(
                &format!("follow-said-{}", p.id),
                &said,
                Tone::Stop,
                pal,
            ))
        })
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
        .on_click(move |_, window, cx| {
            cb.emit(Action::OpenFileHistory(p.clone(), id.clone()), window, cx)
        })
        .child(UiIcon::muted(
            if !f.visibility.is_empty() {
                "lock"
            } else {
                "file"
            },
            13.,
        ))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(1.))
                .child(parts::mono(f.path.clone(), pal).truncate())
                .when_some(f.reason.clone(), |el, r| {
                    el.child(parts::quiet(r, pal).truncate())
                }),
        )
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
fn tree_row(
    r: &FileTreeRowProps,
    project: &str,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let indent = 12. + (r.depth as f32 * 16.);
    if r.is_folder {
        let cb = on_action.clone();
        let dir = r.full_path.clone();
        let warn = pal.signal(Tone::Warn);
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
        .h(px(30.))
        .pl(px(indent + 18.))
        .pr_3()
        .gap(px(6.))
        .items_center()
        .cursor_pointer()
        .when(f.open, |el| el.bg(c(pal.surface_2)))
        .hover(|st| st.bg(c(pal.surface)))
        .on_click(move |_, window, cx| {
            cb.emit(Action::OpenFileHistory(p.clone(), id.clone()), window, cx)
        })
        .child(UiIcon::muted(
            if r.is_personal { "lock" } else { "file" },
            13.,
        ))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(brand::TEXT_13)
                .text_color(c(pal.ink))
                .truncate()
                .child(r.name.clone()),
        )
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

/// Renders the in-app content preview for a selected project file.
fn content_viewer(content: &ContentProps, pal: &Palette) -> AnyElement {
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
            .bg(c(pal.ground))
            .child(parts::heading("Binary file", pal))
            .child(parts::quiet(
                format!("{} — press Open to view in its default app.", content.size),
                pal,
            ))
            .into_any_element();
    }
    if content.text.is_none() {
        return parts::quiet(
            "This file isn't available on disk yet. Press Open folder or wait for sync.",
            pal,
        )
        .into_any_element();
    }
    if content.lines.is_empty() {
        return parts::quiet("Empty file.", pal).into_any_element();
    }
    v_flex()
        .w_full()
        .min_w_0()
        .gap_2()
        .child(
            v_flex()
                .w_full()
                .min_w_0()
                .p_3()
                .gap(px(2.))
                .rounded(brand::RADIUS_CONTROL)
                .border_1()
                .border_color(c(pal.line))
                .bg(c(pal.ground))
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

/// Right-hand File Inspector showing file content, metadata, linked session plan, and versions.
fn inspector(
    project: &ProjectRowProps,
    selected: Option<&FileRowProps>,
    hist: Option<&HistoryProps>,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let Some(f) = selected else {
        return v_flex()
            .w(px(380.))
            .flex_none()
            .h_full()
            .bg(c(pal.surface))
            .border_l_1()
            .border_color(c(pal.line))
            .p_4()
            .items_center()
            .justify_center()
            .gap_2()
            .child(UiIcon::muted("file", 20.))
            .child(
                parts::quiet(
                    "Select any file to read its contents and local version history.",
                    pal,
                )
                .text_center(),
            )
            .into_any_element();
    };
    let s = pal.signal(f.tone);
    let full = desktop_model::files::full_path(&project.folder, &f.path);
    let active_tab = hist.map_or(InspectorTab::Content, |h| h.tab);
    let version_count = hist.map_or(0, |h| h.versions.len());
    let copy_text = hist.and_then(|h| h.content.text.clone());

    let versions_body: AnyElement = match hist {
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
                    .id(SharedString::from(format!("version-{}", v.n)))
                    .test_support()
                    .role(Role::Group)
                    .aria_label(SharedString::from(format!(
                        "{} {}, {}",
                        v.kind, v.when, v.from
                    )))
                    .p_2()
                    .gap_1()
                    .rounded(brand::RADIUS_CONTROL)
                    .border_1()
                    .border_color(c(pal.line))
                    .bg(c(pal.ground))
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
                                    SharedString::from(format!("restore-{}", v.n)),
                                    "Restore this version",
                                    Action::RestoreVersion(project.id.clone(), h.file.clone(), v.n),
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
    };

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

    let tab_body: AnyElement = match active_tab {
        InspectorTab::Content => match hist {
            Some(h) => content_viewer(&h.content, pal),
            None => parts::loading_rows(4, pal),
        },
        InspectorTab::Versions => versions_body,
    };

    v_flex()
        .id("file-inspector")
        .w(px(380.))
        .flex_none()
        .h_full()
        .bg(c(pal.surface))
        .border_l_1()
        .border_color(c(pal.line))
        .child(
            v_flex()
                .p_3()
                .gap_2()
                .border_b_1()
                .border_color(c(pal.line))
                .child(parts::mono(f.path.clone(), pal).truncate())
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
                        .child(parts::plain(
                            "inspect-open",
                            "Open",
                            Action::OpenPath(full.clone()),
                            on_action,
                        ))
                        .child(parts::ghost(
                            "inspect-reveal",
                            "Show in Finder",
                            Action::RevealPath(full),
                            on_action,
                        ))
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
                .child(
                    h_flex()
                        .pt_1()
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
    let mut rel_parts = vec![workspace.to_owned()];
    if !p.repositories.is_empty() {
        rel_parts.push(format!("Repos: {}", p.repositories.join(", ")));
    }
    if !p.shortcuts.is_empty() {
        rel_parts.push(format!("Reads: {}", p.shortcuts.join(", ")));
    }
    let rel_line = rel_parts.join(" · ");

    let mode_btn = |label: &'static str, mode: FilesViewMode| {
        let cb = on_action.clone();
        Button::new(SharedString::from(format!("files-mode-{label}")))
            .ghost()
            .xsmall()
            .label(label)
            .selected(o.view_mode == mode)
            .on_click(move |_, window, cx| cb.emit(Action::SetFilesViewMode(mode), window, cx))
    };

    let search_slot = slots.try_take("file-search").unwrap_or_else(|| {
        div()
            .w(px(160.))
            .h(px(26.))
            .px_2()
            .flex()
            .items_center()
            .rounded(brand::RADIUS_CONTROL)
            .border_1()
            .border_color(c(pal.line))
            .bg(c(pal.ground))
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
            .child(parts::plain(
                "empty-new-file",
                "+ New file",
                Action::OpenNewFile,
                on_action,
            ))
            .into_any_element()
    } else {
        match o.view_mode {
            FilesViewMode::Tree => v_flex()
                .w_full()
                .py_1()
                .children(o.tree.iter().map(|r| tree_row(r, &id, pal, on_action)))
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
        }
    };

    v_flex()
        .size_full()
        // Compact 2-line project detail header (no noisy ACTIVE SESSIONS row)
        .child(
            v_flex()
                .px_5()
                .py_3()
                .gap_1()
                .bg(c(pal.surface))
                .border_b_1()
                .border_color(c(pal.line))
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(parts::ghost(
                            "files-back",
                            "← Projects",
                            Action::ShowFiles,
                            on_action,
                        ))
                        .child(parts::quiet("/", pal))
                        .child(
                            div()
                                .id(SharedString::from(format!("project-{}", p.id)))
                                .test_support()
                                .role(Role::Group)
                                .aria_label(SharedString::from(format!(
                                    "{}: {}",
                                    p.name, p.sentence
                                )))
                                .text_size(brand::TEXT_15)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c(pal.ink))
                                .child(p.name.clone()),
                        )
                        .child(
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
                        .when_some(live, |el, txt| {
                            el.child(parts::quiet(format!("· {txt}"), pal))
                        })
                        .child(div().flex_1())
                        .child(parts::ghost(
                            SharedString::from(format!("open-folder-{}", p.id)),
                            "Open folder",
                            Action::OpenPath(p.folder.clone()),
                            on_action,
                        ))
                        .when(p.has_follow, |el| el.child(follow(p, on_action))),
                )
                .child(parts::quiet(rel_line, pal).truncate()),
        )
        .children(parts::look_line(&o.look, pal).map(|l| div().px_5().pt_2().child(l)))
        // Split body: left folder tree + right file inspector
        .child(
            h_flex()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .child(
                            h_flex()
                                .px_4()
                                .py_2()
                                .gap_2()
                                .items_center()
                                .border_b_1()
                                .border_color(c(pal.line))
                                .child(
                                    h_flex()
                                        .p(px(2.))
                                        .gap(px(2.))
                                        .rounded(brand::RADIUS_CONTROL)
                                        .bg(c(pal.surface))
                                        .border_1()
                                        .border_color(c(pal.line))
                                        .child(mode_btn("Tree", FilesViewMode::Tree))
                                        .child(mode_btn("Attention", FilesViewMode::Attention))
                                        .child(mode_btn("Recent", FilesViewMode::Recent)),
                                )
                                .child(div().flex_1())
                                .child(search_slot)
                                .child(parts::plain(
                                    "open-new-file",
                                    "+ New file",
                                    Action::OpenNewFile,
                                    on_action,
                                )),
                        )
                        .child(
                            div()
                                .id("tree-scroll")
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .child(list_body),
                        ),
                )
                .child(inspector(
                    p,
                    o.selected_file.as_ref(),
                    o.history.as_ref(),
                    pal,
                    on_action,
                )),
        )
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
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(opened(o, pal, slots, &on_action)),
            )
            .into_any_element();
    }

    let content: AnyElement = if props.look.loading {
        parts::loading_rows(3, pal)
    } else if let Some(e) = &props.empty {
        parts::empty(e, Action::OpenAddRepo, pal, &on_action)
    } else {
        v_flex()
            .w_full()
            .px_5()
            .py_4()
            .gap_3()
            .when(props.look.stale_since.is_some(), |el| el.opacity(0.6))
            .children(
                props
                    .projects
                    .iter()
                    .map(|p| project_card(p, pal, &on_action)),
            )
            .when(!props.local_only_repos.is_empty(), |el| {
                el.child(
                    v_flex()
                        .pt_2()
                        .gap_2()
                        .child(parts::heading("Tracked folders without a project", pal))
                        .children(props.local_only_repos.iter().map(|r| {
                            h_flex()
                                .px_3()
                                .py_2()
                                .gap_3()
                                .items_center()
                                .rounded(brand::RADIUS_CONTROL)
                                .border_1()
                                .border_color(c(pal.line))
                                .child(UiIcon::muted("folder", 14.))
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .font_weight(FontWeight::MEDIUM)
                                                .child(r.name.clone()),
                                        )
                                        .child(parts::mono(r.folder.clone(), pal).truncate()),
                                )
                                .child(parts::plain(
                                    SharedString::from(format!("link-unlinked-{}", r.id)),
                                    "Link to project",
                                    Action::OpenAddRepo,
                                    &on_action,
                                ))
                        })),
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
                .child(parts::primary(
                    "projects-add-repo",
                    "+ Add repo",
                    Action::OpenAddRepo,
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
                        .child(content),
                ),
        )
        .into_any_element()
}
