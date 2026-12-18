//! Big project files on screen: a file's kind, size and whether its bytes are here, its preview,
//! its transfer, and Get, Free and Cancel; the machine's transfers; the file's own view for a
//! file that isn't text. The words and the state are the model's (`desktop_model::media`).

use std::path::PathBuf;

use desktop_model::files::FileRowProps;
use desktop_model::media::{PresenceButtonProps, StoredProps, TransferProps};
use desktop_model::props::Action;
use desktop_model::style::Tone;
use gpui_kit::component::button::Button;
use gpui_kit::component::{Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, FontWeight, IntoElement, ObjectFit, ParentElement as _, SharedString, Styled as _,
    StyledImage as _, TestSupportExt as _, div, img, prelude::*, px,
};

use crate::brand::{self, Palette, color as c};
use crate::hot_bridge::UiCallback;
use crate::parts;
use crate::widgets::UiIcon;

/// The file's icon, or its preview picture when the core keeps one. A preview that is missing
/// or can't be read shows the icon: the lock for a personal file, else the picture of its kind.
pub fn file_icon(f: &FileRowProps, personal: bool, side: f32) -> AnyElement {
    let icon: String = if personal {
        "lock".to_owned()
    } else {
        f.stored
            .as_ref()
            .map_or_else(|| "file".to_owned(), |s| s.icon.clone())
    };
    let boxed = |el: AnyElement| {
        div()
            .size(px(side))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .child(el)
            .into_any_element()
    };
    boxed(match f.stored.as_ref().and_then(|s| s.preview.clone()) {
        Some(path) => img(PathBuf::from(path))
            .size(px(side))
            .flex_none()
            .rounded(px(3.))
            .object_fit(ObjectFit::Cover)
            .with_fallback(move || UiIcon::muted(icon.clone(), 13.).into_any_element())
            .into_any_element(),
        None => UiIcon::muted(icon, 13.).into_any_element(),
    })
}

/// "Picture · 38 MiB" for a file whose kind the core read.
pub fn kind_and_size(f: &FileRowProps) -> Option<String> {
    let kind = f.stored.as_ref()?.kind.clone()?;
    Some(if f.size.is_empty() {
        kind
    } else {
        format!("{kind} · {}", f.size)
    })
}

/// A thin bar of how much of a transfer is done.
pub fn bar(fraction: f32, width: f32, pal: &Palette) -> AnyElement {
    div()
        .w(px(width))
        .h(px(4.))
        .flex_none()
        .rounded(px(2.))
        .bg(c(pal.line))
        .child(
            div()
                .h_full()
                .w(px(width * fraction.clamp(0.0, 1.0)))
                .rounded(px(2.))
                .bg(c(pal.ink_2)),
        )
        .into_any_element()
}

/// "Getting · 12 MiB of 38 MiB" and its bar.
pub fn transfer_line(t: &TransferProps, pal: &Palette) -> AnyElement {
    h_flex()
        .gap_2()
        .items_center()
        .child(bar(t.fraction, 56., pal))
        .child(parts::quiet(format!("{} · {}", t.direction, t.line), pal))
        .into_any_element()
}

/// Where a big file's bytes are: a pill, except "On this machine", which is quiet.
pub fn presence(s: &StoredProps, pal: &Palette) -> Option<AnyElement> {
    let word = s.presence.clone()?;
    if s.here {
        return Some(parts::quiet(word, pal).flex_none().into_any_element());
    }
    let sig = pal.signal(s.presence_tone);
    Some(
        div()
            .flex_none()
            .px(px(5.))
            .rounded(brand::RADIUS_CONTROL)
            .bg(c(sig.wash))
            .text_color(c(sig.text))
            .text_size(px(11.))
            .child(word)
            .into_any_element(),
    )
}

fn press(project: &str, file: &str, a: &PresenceButtonProps) -> Action {
    Action::PresenceAct(project.to_owned(), file.to_owned(), a.action.clone())
}

/// One action's button, named with the file for a screen reader.
fn button(
    project: &str,
    file: &str,
    spoken: String,
    a: &PresenceButtonProps,
    on_action: &UiCallback<Action>,
) -> Button {
    let cb = on_action.clone();
    let action = press(project, file, a);
    let label = if a.busy {
        format!("{}…", a.label)
    } else {
        a.label.clone()
    };
    Button::new(SharedString::from(format!("{}-{file}", a.action)))
        .outline()
        .xsmall()
        .label(label)
        .accessibility_label(spoken)
        .disabled(!a.enabled)
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            cb.emit(action.clone(), window, cx)
        })
}

/// The right side of a file's row: the kind and size of a file in the database, and the actions
/// the core allows now for a big one. Nothing for a file without `stored`.
pub fn row_end(
    f: &FileRowProps,
    project: &str,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> Vec<AnyElement> {
    let Some(s) = &f.stored else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if s.presence.is_none()
        && let Some(k) = kind_and_size(f)
    {
        out.push(parts::quiet(k, pal).flex_none().into_any_element());
    }
    out.extend(s.actions.iter().filter(|a| a.allowed).map(|a| {
        let spoken = format!("{} {}", a.label, f.path);
        button(project, &f.id, spoken, a, on_action).into_any_element()
    }));
    out
}

/// The line under a big file's name: its kind and size, or how far its transfer is, and where
/// its bytes are.
pub fn row_detail(f: &FileRowProps, pal: &Palette) -> Option<AnyElement> {
    let s = f.stored.as_ref().filter(|s| s.presence.is_some())?;
    Some(
        h_flex()
            .w_full()
            .flex_wrap()
            .gap_x_2()
            .items_center()
            .min_w_0()
            .map(|el| match &s.transfer {
                Some(t) => el.child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .flex_none()
                        .child(bar(t.fraction, 40., pal))
                        .child(parts::quiet(t.line.clone(), pal)),
                ),
                None => el.children(
                    kind_and_size(f).map(|k| parts::quiet(k, pal).flex_none().into_any_element()),
                ),
            })
            .children(presence(s, pal))
            .into_any_element(),
    )
}

/// What the last action said, under the file's name.
pub fn row_said(f: &FileRowProps, pal: &Palette) -> Option<AnyElement> {
    let said = f.stored.as_ref()?.said.clone()?;
    let stop = pal.signal(Tone::Stop);
    Some(
        div()
            .id(SharedString::from(format!("said-{}", f.id)))
            .test_support()
            .role(gpui_kit::Role::Status)
            .aria_label(SharedString::from(said.clone()))
            .text_size(px(11.))
            .text_color(c(stop.text))
            .child(said)
            .into_any_element(),
    )
}

/// The file's own view for a file that isn't text: its facts, the large preview when the core
/// has one, its transfer, and Get, Free and Cancel each with why not.
pub fn file_view(
    f: &FileRowProps,
    project: &str,
    comfortable: bool,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> Option<AnyElement> {
    let s = f.stored.as_ref().filter(|s| !s.text && s.kind.is_some())?;
    let picture = s.preview.clone().filter(|_| s.picture).map(|path| {
        div()
            .id(SharedString::from(format!("preview-{}", f.id)))
            .test_support()
            .role(gpui_kit::Role::Image)
            .aria_label(SharedString::from(format!("Preview of {}", f.path)))
            .w_full()
            .h(px(if comfortable { 520. } else { 260. }))
            .rounded(brand::RADIUS_CONTROL)
            .border_1()
            .border_color(c(pal.line))
            .bg(c(pal.ground))
            .overflow_hidden()
            .child(
                img(PathBuf::from(path))
                    .size_full()
                    .object_fit(ObjectFit::Contain)
                    .with_fallback({
                        let pal = *pal;
                        move || {
                            div()
                                .size_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(parts::quiet("The preview can't be shown.", &pal))
                                .into_any_element()
                        }
                    }),
            )
            .into_any_element()
    });
    Some(
        v_flex()
            .id(SharedString::from(format!("media-{}", f.id)))
            .w_full()
            .min_w_0()
            .gap_3()
            .when_some(s.facts.clone(), |el, facts| {
                el.child(labelled(
                    format!("facts-{}", f.id),
                    parts::body(facts.clone(), pal).font_weight(FontWeight::MEDIUM),
                    facts,
                ))
            })
            .when_some(s.transfer.as_ref(), |el, t| el.child(transfer_line(t, pal)))
            .when(!s.actions.is_empty(), |el| {
                el.child(v_flex().gap_2().children(s.actions.iter().map(|a| {
                    h_flex()
                        .gap_2()
                        .items_center()
                        .flex_wrap()
                        .child(button(project, &f.id, a.label.clone(), a, on_action).small())
                        .when_some(a.reason.clone(), |el, why| {
                            el.child(labelled(
                                format!("why-{}-{}", a.action, f.id),
                                parts::quiet(why.clone(), pal),
                                why,
                            ))
                        })
                })))
            })
            .children(row_said(f, pal))
            .child(picture.unwrap_or_else(|| kind_placeholder(f, &s.icon, comfortable, pal)))
            .into_any_element(),
    )
}

/// The picture of the file's kind, in the place of a preview it doesn't have.
fn kind_placeholder(f: &FileRowProps, icon: &str, comfortable: bool, pal: &Palette) -> AnyElement {
    let kind = f
        .stored
        .as_ref()
        .and_then(|s| s.kind.clone())
        .unwrap_or_else(|| "File".to_owned());
    div()
        .id(SharedString::from(format!("kind-picture-{}", f.id)))
        .test_support()
        .role(gpui_kit::Role::Image)
        .aria_label(SharedString::from(format!("{kind}, no preview")))
        .w_full()
        .h(px(if comfortable { 180. } else { 112. }))
        .flex()
        .items_center()
        .justify_center()
        .rounded(brand::RADIUS_CONTROL)
        .border_1()
        .border_color(c(pal.line))
        .bg(c(pal.ground))
        .child(UiIcon::muted(icon, if comfortable { 48. } else { 32. }))
        .into_any_element()
}

/// Every transfer of the machine, a line each: above Projects and an opened project.
pub fn transfers(list: &[TransferProps], pal: &Palette) -> Option<AnyElement> {
    if list.is_empty() {
        return None;
    }
    Some(
        v_flex()
            .id("transfers")
            .test_support()
            .role(gpui_kit::Role::Group)
            .aria_label("Transfers")
            .w_full()
            .p_3()
            .gap_2()
            .rounded(brand::RADIUS_ROW)
            .border_1()
            .border_color(c(pal.line))
            .bg(c(pal.surface))
            .child(parts::heading("Transfers", pal))
            .children(list.iter().map(|t| {
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(
                        div()
                            .w(px(64.))
                            .flex_none()
                            .text_size(brand::TEXT_12)
                            .text_color(c(pal.ink_2))
                            .child(t.direction.clone()),
                    )
                    .child(
                        parts::mono(t.path.clone(), pal)
                            .flex_1()
                            .min_w_0()
                            .truncate(),
                    )
                    .child(bar(t.fraction, 80., pal))
                    .child(parts::quiet(t.line.clone(), pal).flex_none())
            }))
            .into_any_element(),
    )
}

/// Text a person (or a screen reader) finds by what it says.
fn labelled(id: String, el: gpui_kit::Div, text: String) -> AnyElement {
    el.id(SharedString::from(id))
        .test_support()
        .role(gpui_kit::Role::Status)
        .aria_label(SharedString::from(text))
        .into_any_element()
}
