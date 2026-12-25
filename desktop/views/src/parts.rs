//! Small pieces every screen uses: text styles, buttons, the Copy button, banners, the empty
//! state, the freshness line and the loading shapes. Ink is the action: primary buttons are ink
//! fills, never green.

use desktop_model::launch::{LaunchOptionsProps, LaunchPickProps};
use desktop_model::props::{Action, EmptyProps, LookProps};
use desktop_model::style::Tone;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, ClickEvent, Div, ElementId, FontWeight, IntoElement, ParentElement as _, Role,
    SharedString, Styled as _, TestSupportExt as _, Window, div, prelude::*, px,
};

use crate::brand::{self, Palette, color as c};
use crate::hot_bridge::{UiCallback, UiSlots};

/// Return to the first match only when the query changes, never on a poll.
pub fn search_scroll(
    id: &'static str,
    query: &str,
    window: &mut Window,
    cx: &mut App,
) -> gpui_kit::ScrollHandle {
    let state = window.use_keyed_state(id, cx, |_, _| {
        (
            gpui_kit::ScrollHandle::new(),
            std::cell::RefCell::new(String::new()),
        )
    });
    let (handle, previous) = state.read(cx);
    if previous.borrow().as_str() != query {
        handle.set_offset(Default::default());
        query.clone_into(&mut previous.borrow_mut());
    }
    handle.clone()
}

pub fn list_search(
    slot: &'static str,
    width: f32,
    slots: &mut UiSlots,
    pal: &Palette,
) -> impl IntoElement {
    let shortcut = if cfg!(target_os = "macos") {
        "⌘F"
    } else {
        "Ctrl+F"
    };
    h_flex()
        .min_w_0()
        .gap_2()
        .items_center()
        .child(div().w(px(width)).min_w_0().children(slots.try_take(slot)))
        .child(quiet(shortcut, pal))
}

pub fn no_matches(
    message: &'static str,
    clear: Action,
    pal: &Palette,
    cb: &UiCallback<Action>,
) -> AnyElement {
    v_flex()
        .w_full()
        .py_4()
        .gap_2()
        .items_center()
        .child(quiet(message, pal))
        .child(plain("clear-search", "Clear search", clear, cb))
        .into_any_element()
}

pub(crate) fn menu(
    id: String,
    label: &str,
    items: Vec<(String, Action)>,
    enabled: bool,
    on_action: &UiCallback<Action>,
) -> AnyElement {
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
    action_menu(trigger, items, on_action)
}

pub(crate) fn action_menu(
    trigger: Button,
    items: Vec<(String, Action)>,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let cb = on_action.clone();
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

/// A recessed track with one raised choice. Keep the button's focus and keyboard behavior.
pub fn segments(pal: &Palette) -> Div {
    h_flex()
        .flex_none()
        .max_w_full()
        .flex_wrap()
        .items_center()
        .p(px(2.))
        .gap(px(2.))
        .rounded(px(9.))
        .bg(c(pal.surface))
        .border_1()
        .border_color(c(pal.line))
}

pub fn segment(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    pal: &Palette,
) -> Button {
    Button::new(id)
        .ghost()
        .small()
        .label(label)
        .flex_none()
        .selected(selected)
        .h(px(24.))
        .px(px(9.))
        .rounded(brand::RADIUS_CONTROL)
        .text_size(brand::TEXT_12)
        .text_color(c(if selected { pal.ink } else { pal.ink_2 }))
        .when(selected, |b| {
            b.bg(c(if pal.dark { pal.surface_2 } else { pal.card }))
                .shadow_sm()
        })
}

/// Counted filters sit directly above a list and wrap when the pane narrows.
pub fn count_filter(
    id: impl Into<ElementId>,
    label: &str,
    count: usize,
    selected: bool,
    pal: &Palette,
) -> Button {
    Button::new(id)
        .ghost()
        .small()
        .selected(selected)
        .accessibility_label(SharedString::from(format!("{label}, {count}")))
        .h(px(28.))
        .px(px(9.))
        .rounded(brand::RADIUS_ROW)
        .text_size(brand::TEXT_12)
        .text_color(c(if selected { pal.ink } else { pal.ink_2 }))
        .when(selected, |b| b.bg(c(pal.surface_2)))
        .label(format!("{label}  {count}"))
}

/// A screen's title.
pub fn title(text: impl Into<SharedString>, pal: &Palette) -> Div {
    div()
        .text_size(brand::TEXT_15)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(c(pal.ink))
        .child(text.into())
}

/// A heading inside a screen.
pub fn heading(text: impl Into<SharedString>, pal: &Palette) -> Div {
    div()
        .text_size(brand::TEXT_12)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(c(pal.ink_2))
        .child(text.into())
}

/// Body text.
pub fn body(text: impl Into<SharedString>, pal: &Palette) -> Div {
    div()
        .text_size(brand::TEXT_13)
        .text_color(c(pal.ink))
        .child(text.into())
}

/// Quiet words.
pub fn quiet(text: impl Into<SharedString>, pal: &Palette) -> Div {
    div()
        .text_size(brand::TEXT_12)
        .text_color(c(pal.ink_2))
        .child(text.into())
}

/// Paths, commands and ids.
pub fn mono(text: impl Into<SharedString>, pal: &Palette) -> Div {
    div()
        .font_family(brand::MONO)
        .text_size(brand::TEXT_12)
        .text_color(c(pal.ink))
        .child(text.into())
}

/// The one button that moves the screen on: an ink fill.
pub fn primary(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    action: Action,
    on_action: &UiCallback<Action>,
) -> Button {
    let cb = on_action.clone();
    Button::new(id)
        .primary()
        .small()
        .label(label)
        .on_click(move |_, window, cx| cb.emit(action.clone(), window, cx))
}

/// Whether this is not the second click of a double click. What the first one did may have put
/// something else in the place of what was pressed.
pub fn is_first(click: &ClickEvent) -> bool {
    click.click_count() < 2
}

/// Any other button: an outline.
pub fn plain(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    action: Action,
    on_action: &UiCallback<Action>,
) -> Button {
    let cb = on_action.clone();
    Button::new(id)
        .outline()
        .small()
        .label(label)
        .on_click(move |_, window, cx| cb.emit(action.clone(), window, cx))
}

/// A quiet button with no edge.
pub fn ghost(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    action: Action,
    on_action: &UiCallback<Action>,
) -> Button {
    let cb = on_action.clone();
    Button::new(id)
        .ghost()
        .small()
        .label(label)
        .on_click(move |_, window, cx| cb.emit(action.clone(), window, cx))
}

/// A path or a command with its Copy button: plain text can't be selected in the window.
pub fn copyable(id: &str, text: &str, pal: &Palette, on_action: &UiCallback<Action>) -> AnyElement {
    let cb = on_action.clone();
    let copied = text.to_owned();
    h_flex()
        .gap_2()
        .items_center()
        .min_w_0()
        .child(
            mono(text.to_owned(), pal)
                .px(px(6.))
                .py(px(2.))
                .rounded(brand::RADIUS_MARK)
                .bg(c(pal.surface_2))
                .min_w_0()
                .truncate(),
        )
        .child(
            Button::new(SharedString::from(format!("copy-{id}")))
                .ghost()
                .xsmall()
                .label("Copy")
                .on_click(move |_, window, cx| cb.emit(Action::Copy(copied.clone()), window, cx)),
        )
        .into_any_element()
}

/// The model and the effort a provider is started with: a row of picks for each, "Default"
/// (the provider's own setting) first, and after the models the field where another model's
/// name is typed. `field` is that field, live; without it (a picture, or a place that drew it
/// already) its text is shown and can't be changed. `named` puts the provider's name above
/// them, where several providers are offered at once. `id` keeps the picks of two places
/// apart.
pub fn launch_options(
    id: &str,
    o: &LaunchOptionsProps,
    named: bool,
    field: Option<AnyElement>,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let f = &o.model_field;
    let typed = !f.text.is_empty();
    let field = div()
        .w(px(190.))
        .child(field.unwrap_or_else(|| {
            div()
                .id(SharedString::from(format!("{id}-{}-model-name", o.tool)))
                .test_support()
                .role(Role::TextInput)
                .aria_label(SharedString::from(f.spoken.clone()))
                .h(px(24.))
                .px(px(8.))
                .flex()
                .items_center()
                .rounded(brand::RADIUS_CONTROL)
                .border_1()
                .border_color(c(if typed { pal.line_strong } else { pal.line }))
                .bg(c(pal.ground))
                .text_size(px(11.5))
                .text_color(c(if typed { pal.ink } else { pal.ink_3 }))
                .truncate()
                .child(if typed {
                    f.text.clone()
                } else {
                    f.placeholder.clone()
                })
                .into_any_element()
        }))
        .into_any_element();
    let mut field = Some(field);
    let mut row = |kind: &'static str, picks: &[LaunchPickProps]| {
        let tool = o.tool.clone();
        let cb = on_action.clone();
        // The picks wrap under themselves, not under the word that names them.
        let chips = h_flex()
            .id(SharedString::from(format!("{id}-{tool}-{kind}-picks")))
            .when(kind == "Model" && o.models.len() > 5, |el| {
                el.max_h(px(112.)).overflow_y_scroll()
            })
            .flex_1()
            .min_w_0()
            .gap(px(5.))
            .items_center()
            .flex_wrap()
            .when_some(
                o.load_label.clone().filter(|_| kind == "Model"),
                |el, label| {
                    let cb = cb.clone();
                    let provider = tool.clone();
                    el.child(
                        Button::new(SharedString::from(format!("{id}-{tool}-load-models")))
                            .ghost()
                            .xsmall()
                            .label(label)
                            .disabled(o.loading)
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                cb.emit(Action::ReadLaunchModels(provider.clone()), window, cx)
                            }),
                    )
                },
            )
            .children(picks.iter().enumerate().map(|(i, p)| {
                let action = if kind == "Model" {
                    Action::SetLaunchModel {
                        tool: tool.clone(),
                        model: p.word.clone(),
                    }
                } else {
                    Action::SetLaunchEffort {
                        tool: tool.clone(),
                        effort: p.word.clone(),
                    }
                };
                let cb = cb.clone();
                let selected = p.selected;
                h_flex()
                    .id(SharedString::from(format!("{id}-{tool}-{kind}-{i}")))
                    .test_support()
                    .role(Role::Button)
                    .aria_label(SharedString::from(p.spoken.clone()))
                    .h(px(24.))
                    .px(px(8.))
                    .items_center()
                    .rounded(brand::RADIUS_CONTROL)
                    .border_1()
                    .cursor_pointer()
                    .text_size(px(11.5))
                    .when(selected, |el| {
                        el.bg(c(pal.surface_2))
                            .border_color(c(pal.line_strong))
                            .text_color(c(pal.ink))
                            .font_weight(FontWeight::MEDIUM)
                    })
                    .when(!selected, |el| {
                        el.bg(c(pal.ground))
                            .border_color(c(pal.line))
                            .text_color(c(pal.ink_2))
                            .hover(|st| st.bg(c(pal.surface_2)).text_color(c(pal.ink)))
                    })
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        cb.emit(action.clone(), window, cx)
                    })
                    .child(p.label.clone())
            }))
            .children(if kind == "Model" { field.take() } else { None });
        h_flex()
            .gap(px(5.))
            .items_start()
            .child(
                div()
                    .w(px(46.))
                    .h(px(24.))
                    .flex()
                    .flex_none()
                    .items_center()
                    .text_size(brand::TEXT_12)
                    .text_color(c(pal.ink_3))
                    .child(kind),
            )
            .child(chips)
    };
    v_flex()
        .gap(px(6.))
        .when(named, |el| {
            el.child(
                h_flex()
                    .gap(px(5.))
                    .items_center()
                    .text_size(brand::TEXT_12)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c(pal.ink_2))
                    .child(crate::widgets::ProviderIcon::new(o.tool.clone(), 12.))
                    .child(o.tool_name.clone()),
            )
        })
        .child(row("Model", &o.models))
        .when_some(o.load_error.clone(), |el, message| {
            el.child(quiet(message, pal).pl(px(51.)))
        })
        .when_some(f.error.as_ref(), |el, error| {
            el.child(
                div()
                    .id(SharedString::from(format!("{id}-{}-model-error", o.tool)))
                    .test_support()
                    .role(Role::Status)
                    .pl(px(51.))
                    .text_size(px(11.5))
                    .text_color(c(pal.signal(Tone::Stop).text))
                    .child(format!(
                        "{error} {} starts with its own model.",
                        o.tool_name
                    )),
            )
        })
        .child(row("Effort", &o.efforts))
        .into_any_element()
}

/// A band that tells something, in a signal's colours, read out by screen readers.
pub fn banner(id: &str, text: &str, tone: Tone, pal: &Palette) -> AnyElement {
    let s = pal.signal(tone);
    div()
        .id(SharedString::from(id.to_owned()))
        .test_support()
        .role(Role::Status)
        .aria_label(SharedString::from(text.to_owned()))
        .w_full()
        .px_4()
        .py_2()
        .rounded(brand::RADIUS_PANEL)
        .bg(c(s.wash))
        .text_color(c(s.text))
        .text_size(brand::TEXT_13)
        .child(text.to_owned())
        .into_any_element()
}

/// Why a list is empty, and the one next step.
pub fn empty(
    e: &EmptyProps,
    action: Action,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    v_flex()
        .w_full()
        .items_center()
        .gap_2()
        .py_8()
        .child(title(e.title.clone(), pal))
        .child(quiet(e.text.clone(), pal).max_w(px(420.)).text_center())
        .when_some(e.button.clone(), |el, label| {
            el.child(
                div()
                    .pt_2()
                    .child(primary("empty-button", label, action, on_action)),
            )
        })
        .into_any_element()
}

/// The freshness line: "Still loading", "Last updated 14:02", or what failed.
pub fn look_line(look: &LookProps, pal: &Palette) -> Option<AnyElement> {
    if let Some(failed) = &look.failed {
        return Some(banner("look-failed", failed, Tone::Stop, pal));
    }
    if let Some(since) = &look.stale_since {
        return Some(quiet(since.clone(), pal).into_any_element());
    }
    if look.slow {
        return Some(quiet("Still loading", pal).into_any_element());
    }
    None
}

/// Grey shapes where rows will be, in the final layout.
pub fn loading_rows(count: usize, pal: &Palette) -> AnyElement {
    v_flex()
        .w_full()
        .children((0..count).map(|i| {
            h_flex()
                .h(px(52.))
                .px_4()
                .gap_3()
                .items_center()
                .border_b_1()
                .border_color(c(pal.line))
                .child(
                    div()
                        .w(px(120.))
                        .h(px(18.))
                        .rounded(brand::RADIUS_CONTROL)
                        .bg(c(pal.surface_2)),
                )
                .child(
                    div()
                        .w(px(180. + 40. * (i % 3) as f32))
                        .h(px(12.))
                        .rounded(brand::RADIUS_MARK)
                        .bg(c(pal.surface_2)),
                )
        }))
        .into_any_element()
}

/// A list of short lines, each with a mark.
pub fn list(lines: &[String], sign: &str, pal: &Palette) -> AnyElement {
    v_flex()
        .w_full()
        .min_w_0()
        .gap_1()
        .children(lines.iter().map(|l| {
            h_flex()
                .w_full()
                .min_w_0()
                .gap_2()
                .items_start()
                .child(
                    div()
                        .w(px(12.))
                        .flex_none()
                        .text_color(c(pal.ink_3))
                        .child(sign.to_owned()),
                )
                .child(body(l.clone(), pal).flex_1().min_w_0())
        }))
        .into_any_element()
}

/// The disabled form of a button, when the core can't take writes.
pub fn maybe_disabled(button: Button, disabled: bool) -> Button {
    button.disabled(disabled)
}

/// Draws nothing: an element for an `if` without an `else`.
pub fn nothing() -> AnyElement {
    div().into_any_element()
}

/// The window's own palette, for views called from tests and the root.
pub fn palette(_window: &Window, cx: &App) -> Palette {
    brand::palette(cx)
}
