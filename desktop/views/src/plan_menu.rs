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
use crate::parts;
use crate::plan_keys::focus_of;

/// "…" of a plan.
pub(crate) struct More<'a> {
    pub file: &'a str,
    pub props: &'a PlanMoreProps,
    /// Its menu, when that is open.
    pub menu: Option<&'a PlanMenuProps>,
    /// It has no ground while nobody points at it.
    pub quiet: bool,
    pub focus: &'a FocusHandle,
}

/// "…", 28 by 28, with the menu under it while that is open.
pub(crate) fn more(
    m: More<'_>,
    on_action: &UiCallback<Action>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let pal = brand::palette(cx);
    let (cb, action) = (on_action.clone(), m.props.action.clone());
    let held = m.focus.is_focused(window) || m.menu.is_some();
    let ring = held && window.last_input_was_keyboard();
    let quiet = m.quiet && !held;
    let id = SharedString::from(format!("plan-more-{}", m.file));
    let (ink, ground) = (c(pal.ink), c(pal.surface_2));
    let dot = || {
        let dot = div().size(px(2.5)).rounded_full();
        dot.bg(if quiet { c(pal.ink_2) } else { ink })
            .group_hover(id.clone(), |st| st.bg(ink))
    };
    div()
        .relative()
        .flex_none()
        .child(
            h_flex()
                .id(id.clone())
                .test_support()
                .track_focus(m.focus)
                .group(id.clone())
                .role(Role::Button)
                .aria_label(SharedString::from(m.props.spoken.clone()))
                .aria_expanded(m.menu.is_some())
                .size(px(28.))
                .gap(px(2.25))
                .items_center()
                .justify_center()
                .rounded(brand::RADIUS_CONTROL)
                .when(!quiet, |el| el.bg(ground))
                .hover(|st| st.bg(ground))
                .cursor_pointer()
                .when(ring, |el| el.focus_ring_style(window, cx))
                .on_click(move |ev, window, cx| {
                    cx.stop_propagation();
                    if parts::is_first(ev) {
                        cb.emit(action.clone(), window, cx);
                    }
                })
                .children([dot(), dot(), dot()]),
        )
        .children(m.menu.map(|open| {
            let open = menu(open, &pal, on_action, window, cx);
            under(UNDER_MORE, open, on_action, window)
        }))
        .into_any_element()
}

/// From the upper edge of "…" to what opens under it.
pub(crate) const UNDER_MORE: f32 = 34.;

/// What is open for a plan, over all else in the window: `top` below the upper edge of what it
/// is drawn in, with its right edge at that one's. A press beside it closes it, but not the second
/// one of the double click that opened it. Nothing behind it moves meanwhile.
pub(crate) fn under(
    top: f32,
    open: AnyElement,
    on_action: &UiCallback<Action>,
    window: &Window,
) -> AnyElement {
    let beside = on_action.clone();
    let screen = window.viewport_size();
    div()
        .absolute()
        .top(px(top))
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
                        .on_any_mouse_down(move |press, window, cx| {
                            cx.stop_propagation();
                            window.prevent_default();
                            if press.click_count < 2 {
                                beside.emit(Action::DismissOverlay, window, cx);
                            }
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
                    .child(open),
            )
            .with_priority(2),
        )
        .into_any_element()
}

/// The widest menu: a longer name of a plan is cut. A screen reader says it whole.
const WIDEST: f32 = 320.;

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
    let keys = on_action.clone();
    let on_return = m.on_return.clone();
    v_flex()
        .id("plan-menu")
        .test_support()
        .track_focus(&focus)
        .role(Role::Menu)
        .aria_label(SharedString::from(m.spoken.clone()))
        .group("plan-menu")
        .occlude()
        .min_w(px(190.))
        .max_w(px(WIDEST))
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
        .focus_trap("plan-menu", &focus)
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
        .on_click(move |ev, window, cx| {
            cx.stop_propagation();
            if enabled && parts::is_first(ev) {
                cb.emit(action.clone(), window, cx);
            }
        })
        .child(div().min_w_0().truncate().child(l.words.clone()))
        .into_any_element()
}
