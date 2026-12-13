//! Files: where this computer's project files are, whether they are safe, and what needs the
//! person. What needs a decision is on top. The app never shows a file's content: [Open folder]
//! and [Open] hand it to the system, whose editor does that better.

use desktop_model::files::{
    FileRowProps, FilesProps, HistoryProps, NeedProps, OpenProjectProps, ProjectRowProps,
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

/// A row that needs the person: the sentence in its signal's colours, the files it names, and
/// its buttons.
fn need(n: &NeedProps, pal: &Palette, on_action: &UiCallback<Action>) -> AnyElement {
    let s = pal.signal(n.tone);
    let off = n.busy || !n.enabled;
    let mut buttons = h_flex().gap_2().items_center();
    for (i, (word, label)) in n.choices.iter().enumerate() {
        let id = SharedString::from(format!("choice-{word}-{}", n.id));
        let action = Action::FolderDecision(n.project.clone(), word.clone());
        // The first choice moves the screen on; the other is an outline.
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

/// One project: name, its sentence, its folder with [Open folder], and the switch when the core
/// allows one.
fn project(
    p: &ProjectRowProps,
    pal: &Palette,
    on_action: &UiCallback<Action>,
    opened: bool,
) -> AnyElement {
    let s = pal.signal(p.tone);
    let cb = on_action.clone();
    let id = p.id.clone();
    let name = div()
        .id(SharedString::from(format!("project-{}", p.id)))
        .test_support()
        .role(Role::Button)
        .aria_label(SharedString::from(format!("{}: {}", p.name, p.sentence)))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(c(pal.ink))
        .when(!opened, |el| {
            el.cursor_pointer()
                .hover(|st| st.text_color(c(pal.ink_2)))
                .on_click(move |_, window, cx| cb.emit(Action::OpenProject(id.clone()), window, cx))
        })
        .child(p.name.clone());
    v_flex()
        .w_full()
        .gap_1()
        .px_4()
        .py_3()
        .border_b_1()
        .border_color(c(pal.line))
        .child(
            h_flex()
                .gap_3()
                .items_center()
                .child(name)
                .child(
                    div()
                        .px(px(6.))
                        .rounded(brand::RADIUS_CONTROL)
                        .bg(c(s.wash))
                        .text_color(c(s.text))
                        .text_size(brand::TEXT_12)
                        .child(p.sentence.clone()),
                )
                .child(div().flex_1())
                .when(p.has_follow, |el| el.child(follow(p, on_action))),
        )
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .child(parts::copyable(
                    &format!("folder-{}", p.id),
                    &p.folder,
                    pal,
                    on_action,
                ))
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

/// One file: its word and why, who sees it, when it changed. Pressing it opens its history.
fn file(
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
        .min_h(px(40.))
        .px_4()
        .gap_3()
        .items_center()
        .border_b_1()
        .border_color(c(pal.line))
        .cursor_pointer()
        .when(f.open, |el| el.bg(c(pal.surface)))
        .hover(|st| st.bg(c(pal.surface)))
        .on_click(move |_, window, cx| {
            cb.emit(Action::OpenFileHistory(p.clone(), id.clone()), window, cx)
        })
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(parts::mono(f.path.clone(), pal).truncate())
                .when_some(f.reason.clone(), |el, r| el.child(parts::quiet(r, pal))),
        )
        .when(!f.visibility.is_empty(), |el| {
            el.child(parts::quiet(f.visibility.clone(), pal))
        })
        .child(
            div()
                .px(px(6.))
                .rounded(brand::RADIUS_CONTROL)
                .bg(c(s.wash))
                .text_color(c(s.text))
                .text_size(brand::TEXT_12)
                .child(f.word.clone()),
        )
        .child(
            div()
                .w(px(70.))
                .flex_none()
                .text_size(brand::TEXT_12)
                .text_color(c(pal.ink_3))
                .child(f.size.clone()),
        )
        .child(
            div()
                .w(px(60.))
                .flex_none()
                .text_size(brand::TEXT_12)
                .text_color(c(pal.ink_3))
                .child(f.when.clone()),
        )
        .into_any_element()
}

/// A file's local history: each version, where it came from, and [Restore this version].
fn history(
    h: &HistoryProps,
    project: &str,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let body: AnyElement = if h.loading {
        parts::loading_rows(2, pal)
    } else if let Some(failed) = &h.failed {
        parts::banner("history-failed", failed, Tone::Stop, pal)
    } else {
        v_flex()
            .gap_1()
            .children(h.versions.iter().map(|v| {
                h_flex()
                    .id(SharedString::from(format!("version-{}", v.n)))
                    .test_support()
                    .role(Role::Group)
                    .aria_label(SharedString::from(format!(
                        "{} {}, {}",
                        v.kind, v.when, v.from
                    )))
                    .gap_3()
                    .items_center()
                    .when(!v.kept, |el| el.opacity(0.5))
                    .child(div().w(px(110.)).flex_none().child(v.when.clone()))
                    .child(div().w(px(70.)).flex_none().child(v.kind.clone()))
                    .child(parts::quiet(v.from.clone(), pal).flex_1())
                    .child(parts::quiet(v.size.clone(), pal))
                    .when(v.can_restore, |el| {
                        el.child(
                            parts::plain(
                                SharedString::from(format!("restore-{}", v.n)),
                                "Restore this version",
                                Action::RestoreVersion(project.to_owned(), h.file.clone(), v.n),
                                on_action,
                            )
                            .loading(v.busy)
                            .disabled(v.busy),
                        )
                    })
            }))
            .into_any_element()
    };
    v_flex()
        .w_full()
        .gap_2()
        .px_4()
        .py_3()
        .bg(c(pal.surface))
        .border_b_1()
        .border_color(c(pal.line))
        .child(parts::heading(format!("History of {}", h.path), pal))
        .when_some(h.said.clone(), |el, said| {
            el.child(parts::banner("restore-said", &said, Tone::Stop, pal))
        })
        .child(body)
        .into_any_element()
}

fn opened(o: &OpenProjectProps, pal: &Palette, on_action: &UiCallback<Action>) -> AnyElement {
    let id = o.project.id.clone();
    let rows = |files: &[FileRowProps]| -> Vec<AnyElement> {
        let mut out = Vec::new();
        for f in files {
            out.push(file(f, &id, pal, on_action));
            if f.open
                && let Some(h) = &o.history
            {
                out.push(history(h, &id, pal, on_action));
            }
        }
        out
    };
    v_flex()
        .w_full()
        .child(h_flex().px_4().pt_3().child(parts::ghost(
            "files-back",
            "All projects",
            Action::ShowFiles,
            on_action,
        )))
        .child(project(&o.project, pal, on_action, true))
        .children(parts::look_line(&o.look, pal).map(|l| div().px_4().pt_2().child(l)))
        .when_some(o.empty.clone(), |el, text| {
            el.child(div().px_4().py_6().child(parts::quiet(text, pal)))
        })
        .when(!o.attention.is_empty(), |el| {
            el.child(
                div()
                    .px_4()
                    .pt_4()
                    .pb_1()
                    .child(parts::heading("Not up to date", pal)),
            )
            .children(rows(&o.attention))
        })
        .when(!o.recent.is_empty(), |el| {
            el.child(
                div()
                    .px_4()
                    .pt_4()
                    .pb_1()
                    .child(parts::heading("Changed most recently", pal)),
            )
            .children(rows(&o.recent))
        })
        .into_any_element()
}

#[hot_ui::hot_ui]
pub fn render_files(
    props: &FilesProps,
    pal: &Palette,
    _slots: &mut UiSlots,
    on_action: UiCallback<Action>,
    _window: &mut Window,
    _cx: &mut App,
) -> AnyElement {
    let needs = v_flex()
        .w_full()
        .gap_2()
        .px_4()
        .pt_3()
        .children(props.needs.iter().map(|n| need(n, pal, &on_action)));
    let content: AnyElement = if let Some(o) = &props.open {
        opened(o, pal, &on_action)
    } else if props.look.loading {
        parts::loading_rows(3, pal)
    } else if let Some(e) = &props.empty {
        parts::empty(e, Action::ShowFiles, pal, &on_action)
    } else {
        v_flex()
            .w_full()
            .when(props.look.stale_since.is_some(), |el| el.opacity(0.6))
            .child(
                div()
                    .px_4()
                    .pt_4()
                    .pb_1()
                    .child(parts::heading("Projects", pal)),
            )
            .children(
                props
                    .projects
                    .iter()
                    .map(|p| project(p, pal, &on_action, false)),
            )
            .into_any_element()
    };
    div()
        .id("files")
        .size_full()
        .overflow_y_scroll()
        .child(
            v_flex()
                .w_full()
                .pb_4()
                .child(
                    h_flex()
                        .px_4()
                        .pt_4()
                        .gap_2()
                        .items_center()
                        .child(parts::title("Files", pal))
                        .child(div().flex_1())
                        .children(
                            props
                                .open
                                .is_none()
                                .then(|| parts::look_line(&props.look, pal))
                                .flatten(),
                        ),
                )
                .when(!props.needs.is_empty(), |el| el.child(needs))
                .child(content),
        )
        .into_any_element()
}
