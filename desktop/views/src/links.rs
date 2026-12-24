//! Links between sessions: the question on a session whose work may have gone on in another
//! one, the lines that say where work went on and where it came from, and the picker.

use std::cell::RefCell;
use std::rc::Rc;

use desktop_model::links::{
    LinkAskProps, LinkLineProps, LinkPickerProps, LinkPlanProps, LinkProps, LinkRowProps,
};
use desktop_model::props::Action;
use desktop_model::style::Tone;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, FontWeight, IntoElement, ParentElement as _, Role, ScrollHandle, SharedString,
    Styled as _, TestSupportExt as _, Window, div, prelude::*, px, relative,
};

use crate::brand::{self, Palette, color as c};
use crate::hot_bridge::{UiCallback, UiSlots};
use crate::now::{answer, aside_button};
use crate::parts;
use crate::widgets::{ProviderIcon, UiIcon};

/// Where a session's work went on or came from, the question about it, and why the last answer
/// didn't happen; `None` when there is nothing to say. [`offer`] is drawn apart.
pub(crate) fn block(
    l: &LinkProps,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> Option<AnyElement> {
    if l.lines.is_empty() && l.ask.is_none() && l.failed.is_none() {
        return None;
    }
    Some(
        v_flex()
            .id("session-links")
            .test_support()
            .w_full()
            .gap_2()
            .children(l.lines.iter().map(|x| line(x, pal, on_action)))
            .when_some(l.ask.as_ref(), |el, a| el.child(ask(a, pal, on_action)))
            .when_some(l.failed.as_ref(), |el, why| {
                el.child(parts::banner("link-failed", why, Tone::Stop, pal))
            })
            .into_any_element(),
    )
}

/// [Link existing session].
pub(crate) fn offer(
    l: &LinkProps,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> Option<AnyElement> {
    l.offer
        .as_ref()
        .map(|a| aside_button(a, false, pal, on_action))
}

/// "Continued in Codex", the other session's title, where that session is when it isn't here,
/// [Open that session] and [Remove link].
fn line(l: &LinkLineProps, pal: &Palette, on_action: &UiCallback<Action>) -> AnyElement {
    let small = |text: &str| {
        div()
            .truncate()
            .text_size(brand::TEXT_12)
            .text_color(c(pal.ink_2))
            .child(text.to_owned())
    };
    let mut spoken = format!("{}, {}", l.text, l.detail);
    if !l.place.is_empty() {
        spoken = format!("{spoken}, {}", l.place);
    }
    h_flex()
        .id(SharedString::from(l.id.clone()))
        .test_support()
        .role(Role::Group)
        .aria_label(SharedString::from(spoken))
        .w_full()
        .flex_wrap()
        .gap_2()
        .items_center()
        .child(ProviderIcon::new(l.agent_word.clone(), 16.))
        .child(
            v_flex()
                .flex_1()
                .min_w(px(140.))
                .child(
                    div()
                        .text_size(brand::TEXT_13)
                        .font_weight(FontWeight::MEDIUM)
                        // Only where the work is now stands out.
                        .text_color(c(if l.past { pal.ink_2 } else { pal.ink }))
                        .child(l.text.clone()),
                )
                .child(small(&l.detail))
                .when(!l.place.is_empty(), |el| el.child(small(&l.place))),
        )
        // Together: in the narrow pane both go under the words.
        .child(
            h_flex()
                .gap_2()
                .children(l.open.as_ref().map(|a| answer(a, false, pal, on_action)))
                .children(
                    l.remove
                        .as_ref()
                        .map(|a| aside_button(a, false, pal, on_action)),
                ),
        )
        .into_any_element()
}

/// "Did you continue in Codex?", why rondun asks, and the answers.
fn ask(a: &LinkAskProps, pal: &Palette, on_action: &UiCallback<Action>) -> AnyElement {
    let small = |text: &str| {
        div()
            .text_size(brand::TEXT_12)
            .text_color(c(pal.ink_2))
            .child(text.to_owned())
    };
    v_flex()
        .id("link-ask")
        .test_support()
        .role(Role::Group)
        .aria_label(SharedString::from(a.question.clone()))
        .w_full()
        .p_3()
        .gap_1()
        .rounded(brand::RADIUS_ROW)
        .border_1()
        .border_color(c(pal.line_strong))
        .bg(c(pal.ground))
        .child(
            div()
                .text_size(brand::TEXT_13)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(c(pal.ink))
                .child(a.question.clone()),
        )
        .when(!a.reason.is_empty(), |el| el.child(small(&a.reason)))
        .when(!a.detail.is_empty(), |el| {
            el.child(small(&a.detail).truncate())
        })
        .child(
            h_flex()
                .pt_1()
                .flex_wrap()
                .gap_2()
                .children(a.answers.iter().map(|b| {
                    if b.primary {
                        answer(b, false, pal, on_action)
                    } else {
                        aside_button(b, false, pal, on_action)
                    }
                })),
        )
        .into_any_element()
}

fn picker_row(r: &LinkRowProps, pal: &Palette, on_action: &UiCallback<Action>) -> AnyElement {
    let cb = on_action.clone();
    let action = r.action.clone();
    h_flex()
        .id(SharedString::from(r.id.clone()))
        .test_support()
        .role(Role::RadioButton)
        .aria_label(SharedString::from(r.spoken.clone()))
        .aria_selected(r.picked)
        .flex_none()
        .w_full()
        .px_3()
        .py_2()
        .gap_3()
        .items_center()
        .rounded(brand::RADIUS_ROW)
        .border_1()
        .border_color(c(if r.picked { pal.ink } else { pal.line }))
        .bg(c(if r.picked { pal.surface_2 } else { pal.surface }))
        .cursor_pointer()
        .hover(|st| st.bg(c(pal.surface_2)))
        .on_click(move |_, window, cx| cb.emit(action.clone(), window, cx))
        .child(ProviderIcon::new(r.agent_word.clone(), 18.))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .truncate()
                        .text_size(brand::TEXT_13)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c(pal.ink))
                        .child(r.title.clone()),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(brand::TEXT_12)
                        .text_color(c(pal.ink_2))
                        .child(r.meta.clone()),
                )
                .when_some(r.reason.clone(), |el, why| {
                    el.child(
                        div()
                            .text_size(brand::TEXT_12)
                            .text_color(c(pal.signal(Tone::Wait).text))
                            .child(why),
                    )
                }),
        )
        .when(r.picked, |el| el.child(UiIcon::new("check", 13.)))
        .into_any_element()
}

/// The lists under their headings, and the place of the chosen row among all of it. One choice
/// is made across the lists, so together they are one group.
fn picker_rows(
    p: &LinkPickerProps,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> (Vec<AnyElement>, Option<(usize, String)>) {
    let mut items: Vec<AnyElement> = Vec::new();
    let mut chosen = None;
    for l in &p.lists {
        let first = items.is_empty();
        items.push(
            parts::heading(l.heading.clone(), pal)
                .id(SharedString::from(l.heading.clone()))
                .test_support()
                .role(Role::Heading)
                .aria_label(SharedString::from(l.heading.clone()))
                .flex_none()
                .when(!first, |el| el.pt_3())
                .into_any_element(),
        );
        for r in &l.rows {
            if r.picked {
                chosen = Some((items.len(), r.id.clone()));
            }
            items.push(picker_row(r, pal, on_action));
        }
    }
    (items, chosen)
}

/// The scroll of the lists: at the top after a new search, and then as far as the chosen row
/// needs to be in view, since Enter links it. The same when the choice moves, as the arrow keys
/// do, when its row does, and when something else takes room from the lists. After that the
/// person has it.
fn picker_scroll(
    p: &LinkPickerProps,
    chosen: Option<(usize, String)>,
    window: &mut Window,
    cx: &mut App,
) -> ScrollHandle {
    let handle = parts::search_scroll("link-picker-scroll", &p.search, window, cx);
    let shown =
        window.use_keyed_state("link-picker-chosen", cx, |_, _| Rc::new(RefCell::new(None)));
    let shown = shown.read(cx).clone();
    let ix = chosen.as_ref().map(|(ix, _)| *ix);
    let under = (p.plan.is_some(), p.team.clone(), p.failed.clone());
    let now = Some((p.search.clone(), chosen, under, window.viewport_size()));
    if *shown.borrow() != now {
        if let Some(ix) = ix {
            handle.scroll_to_item(ix);
        }
        *shown.borrow_mut() = now;
    }
    handle
}

/// The plan that goes with the link, and the menu with the others.
fn picker_plan(p: &LinkPlanProps, pal: &Palette, on_action: &UiCallback<Action>) -> AnyElement {
    h_flex()
        .flex_none()
        .w_full()
        .gap_3()
        .items_center()
        .child(parts::body(p.label.clone(), pal).flex_none())
        .child(div().max_w(px(260.)).min_w_0().child(parts::menu(
            "link-plan".into(),
            &p.title,
            p.choices.clone(),
            true,
            on_action,
        )))
        .child(
            parts::quiet(p.path.clone(), pal)
                .flex_1()
                .min_w_0()
                .truncate(),
        )
        .into_any_element()
}

/// The picker that links two sessions: the ones this session's work may have gone on in, and
/// the ones it may have come from. Nothing is chosen for the person.
pub(crate) fn picker(
    p: &LinkPickerProps,
    pal: &Palette,
    slots: &mut UiSlots,
    on_action: &UiCallback<Action>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let close_cb = on_action.clone();
    let x_cb = on_action.clone();
    let send_cb = on_action.clone();
    let (rows, chosen) = picker_rows(p, pal, on_action);
    let scroll = picker_scroll(p, chosen, window, cx);
    div()
        .id("link-picker-backdrop")
        .absolute()
        .inset_0()
        .occlude()
        .bg(brand::backdrop(pal.dark))
        .flex()
        .items_center()
        .justify_center()
        .on_click(move |_, window, cx| close_cb.emit(Action::CloseLinks, window, cx))
        .child(
            v_flex()
                .id("link-picker")
                .test_support()
                .role(Role::Dialog)
                .aria_label(SharedString::from(p.title.clone()))
                .w(px(560.))
                .max_w(relative(0.94))
                .max_h(relative(0.92))
                .rounded(brand::RADIUS_OVERLAY)
                .bg(brand::floating_bg(pal.dark))
                .border_1()
                .border_color(brand::floating_rim(pal.dark))
                .shadow_lg()
                .overflow_hidden()
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(
                    h_flex()
                        .flex_none()
                        .px_5()
                        .py_3()
                        .gap_3()
                        .items_center()
                        .border_b_1()
                        .border_color(c(pal.line))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(parts::title(p.title.clone(), pal))
                                .child(parts::quiet(p.session.clone(), pal).truncate()),
                        )
                        .child(
                            div()
                                .id("close-link-picker")
                                .test_support()
                                .role(Role::Button)
                                .aria_label("Close")
                                .flex_none()
                                .size(px(26.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(brand::RADIUS_CONTROL)
                                .cursor_pointer()
                                .hover(|st| st.bg(c(pal.surface_2)))
                                .on_click(move |_, window, cx| {
                                    x_cb.emit(Action::CloseLinks, window, cx)
                                })
                                .child(UiIcon::muted("close", 13.)),
                        ),
                )
                .child(
                    v_flex()
                        .id("link-picker-body")
                        .min_h_0()
                        // Only in a very low window: the lists give way first.
                        .overflow_y_scroll()
                        .px_5()
                        .py_4()
                        .gap_3()
                        .child(parts::quiet(p.what.clone(), pal).flex_none())
                        .child(
                            div()
                                .flex_none()
                                .w_full()
                                .children(slots.try_take("link-search")),
                        )
                        .when(p.loading, |el| el.child(parts::loading_rows(3, pal)))
                        .when_some(p.empty.clone(), |el, text| {
                            el.child(
                                parts::body(text, pal)
                                    .id("link-picker-empty")
                                    .test_support(),
                            )
                        })
                        .when(p.no_match, |el| {
                            let said = "No sessions match your search";
                            let clear = Action::SetLinkSearch(String::new());
                            el.child(
                                div()
                                    .id("link-picker-no-match")
                                    .test_support()
                                    .role(Role::Status)
                                    .aria_label(said)
                                    .child(parts::no_matches(said, clear, pal, on_action)),
                            )
                        })
                        .when(!rows.is_empty(), |el| {
                            el.child(
                                v_flex()
                                    .id("link-picker-lists")
                                    .test_support()
                                    .role(Role::RadioGroup)
                                    .aria_label("Sessions to link")
                                    .min_h(px(110.))
                                    .overflow_y_scroll()
                                    .track_scroll(&scroll)
                                    .gap_1()
                                    .children(rows),
                            )
                        })
                        .when_some(p.plan.as_ref(), |el, plan| {
                            el.child(picker_plan(plan, pal, on_action))
                        })
                        .when_some(p.team.clone(), |el, text| {
                            el.child(parts::quiet(text, pal).flex_none())
                        })
                        .when_some(p.failed.as_ref(), |el, why| {
                            el.child(div().flex_none().child(parts::banner(
                                "link-picker-failed",
                                why,
                                Tone::Stop,
                                pal,
                            )))
                        }),
                )
                .child(
                    h_flex()
                        .flex_none()
                        .px_5()
                        .py_3()
                        .gap_2()
                        .justify_end()
                        .bg(c(pal.surface))
                        .rounded_b(brand::RADIUS_OVERLAY)
                        .border_t_1()
                        .border_color(c(pal.line))
                        .child(parts::ghost(
                            "cancel-link-picker",
                            "Cancel",
                            Action::CloseLinks,
                            on_action,
                        ))
                        .child(
                            Button::new("send-link")
                                .primary()
                                .small()
                                .label(p.button.clone())
                                .loading(p.busy)
                                .disabled(!p.can_send)
                                .on_click(move |_, window, cx| {
                                    send_cb.emit(Action::SendLink, window, cx)
                                }),
                        ),
                ),
        )
        .into_any_element()
}
