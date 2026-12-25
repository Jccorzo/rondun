//! "…" of a plan, and the menu under it: open the plan, and change what it waits for, what it
//! is part of and whether it is done. The model says which lines there are and which one the
//! keys are at.

use desktop_model::plans::{PlanMenuLineProps, PlanMenuProps, PlanMoreProps};
use desktop_model::props::Action;
use gpui_kit::base::FocusTrapElement as _;
use gpui_kit::component::{ThemeStyled as _, h_flex, v_flex};
use gpui_kit::{
    Anchor, AnyElement, App, FocusHandle, IntoElement, KeyDownEvent, ParentElement as _, Role,
    SharedString, Styled as _, TestSupportExt as _, Window, anchored, deferred, div, point,
    prelude::*, px,
};

use crate::brand::{self, Palette, color as c};
use crate::hot_bridge::UiCallback;
use crate::plan_keys::focus_of;

/// "…", 28 by 28, with the menu under it while that is open.
pub(crate) fn more(
    file: &str,
    m: &PlanMoreProps,
    open: Option<&PlanMenuProps>,
    focus: &FocusHandle,
    on_action: &UiCallback<Action>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let pal = brand::palette(cx);
    let (cb, action) = (on_action.clone(), m.action.clone());
    let held = focus.is_focused(window) || open.is_some();
    let ring = held && window.last_input_was_keyboard();
    let dot = || div().size(px(2.5)).rounded_full().bg(c(pal.ink));
    div()
        .relative()
        .flex_none()
        .child(
            h_flex()
                .id(SharedString::from(format!("plan-more-{file}")))
                .test_support()
                .track_focus(focus)
                .role(Role::Button)
                .aria_label(SharedString::from(m.spoken.clone()))
                .aria_expanded(open.is_some())
                .size(px(28.))
                .gap(px(2.25))
                .items_center()
                .justify_center()
                .rounded(brand::RADIUS_CONTROL)
                .bg(c(pal.surface_2))
                .cursor_pointer()
                .when(ring, |el| el.focus_ring_style(window, cx))
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    cb.emit(action.clone(), window, cx);
                })
                .children([dot(), dot(), dot()]),
        )
        .children(open.map(|m| menu(m, &pal, on_action, window, cx)))
        .into_any_element()
}

/// The menu, with its right edge under that of "…". A press beside it closes it, and nothing
/// behind it moves meanwhile.
fn menu(
    m: &PlanMenuProps,
    pal: &Palette,
    on_action: &UiCallback<Action>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let focus = focus_of("plan-menu-focus", window, cx);
    if !focus.is_focused(window) {
        focus.focus(window, cx);
    }
    let (beside, keys) = (on_action.clone(), on_action.clone());
    let on_return = m.on_return.clone();
    let screen = window.viewport_size();
    div()
        .absolute()
        .top(px(34.))
        .right_0()
        .size_0()
        .child(
            deferred(
                anchored().position(point(px(0.), px(0.))).child(
                    div()
                        .id("plan-menu-beside")
                        .w(screen.width)
                        .h(screen.height)
                        .occlude()
                        .on_any_mouse_down(move |_, window, cx| {
                            cx.stop_propagation();
                            window.prevent_default();
                            beside.emit(Action::DismissOverlay, window, cx);
                        }),
                ),
            )
            .with_priority(1),
        )
        .child(
            deferred(
                anchored()
                    .anchor(Anchor::TopRight)
                    .snap_to_window_with_margin(px(8.))
                    .child(
                        v_flex()
                            .id("plan-menu")
                            .test_support()
                            .track_focus(&focus)
                            .role(Role::Menu)
                            .aria_label(SharedString::from(m.spoken.clone()))
                            .group("plan-menu")
                            .occlude()
                            .min_w(px(190.))
                            .p(px(5.))
                            .gap(px(1.))
                            .popover_style(cx)
                            .rounded(brand::RADIUS_PANEL)
                            .on_any_mouse_down(|_, window, cx| {
                                cx.stop_propagation();
                                window.prevent_default();
                            })
                            .on_key_down(move |ev: &KeyDownEvent, window, cx| {
                                let action = match ev.keystroke.key.as_str() {
                                    "up" => Some(Action::StepPlanGesture { down: false }),
                                    "down" => Some(Action::StepPlanGesture { down: true }),
                                    "enter" if !ev.is_held => on_return.clone(),
                                    "enter" => None,
                                    _ => return,
                                };
                                cx.stop_propagation();
                                if let Some(action) = action {
                                    keys.emit(action, window, cx);
                                }
                            })
                            .children(m.lines.iter().enumerate().flat_map(|(i, l)| {
                                let rule = l.begins.then(|| {
                                    let rule = div().mx(px(-5.)).my(px(4.)).h(px(1.));
                                    rule.bg(c(pal.line)).into_any_element()
                                });
                                rule.into_iter().chain([line(i, l, pal, on_action)])
                            }))
                            .focus_trap("plan-menu", &focus),
                    ),
            )
            .with_priority(2),
        )
        .into_any_element()
}

/// The line the keys are at has a ground, and gives it up while the mouse is at another one.
fn line(
    i: usize,
    l: &PlanMenuLineProps,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let (cb, action, enabled) = (on_action.clone(), l.action.clone(), l.enabled);
    let ground = c(pal.surface_2);
    h_flex()
        .id(SharedString::from(format!("plan-menu-{i}")))
        .test_support()
        .role(Role::MenuItem)
        .aria_label(SharedString::from(l.words.clone()))
        .aria_selected(l.at)
        .when(l.at, |el| el.aria_active_descendant())
        .h(px(28.))
        .px(px(9.))
        .items_center()
        .rounded(brand::RADIUS_CONTROL)
        .text_size(brand::TEXT_12)
        .text_color(c(pal.ink))
        .whitespace_nowrap()
        .when(l.at, |el| {
            el.bg(ground)
                .group_hover("plan-menu", |st| st.bg(ground.opacity(0.)))
        })
        .map(|el| match enabled {
            true => el.cursor_pointer().hover(move |st| st.bg(ground)),
            false => el.opacity(0.5),
        })
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            if enabled {
                cb.emit(action.clone(), window, cx);
            }
        })
        .child(l.words.clone())
        .into_any_element()
}
