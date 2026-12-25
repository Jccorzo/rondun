//! The picker of a plan: what must be done before it, or which plan it is a part of. In the place
//! of the plans stands the form of something a person does. The model says which lines there are,
//! which one the keys are at and what Return does; the two fields are the window's own.

use std::cell::RefCell;
use std::rc::Rc;

use desktop_model::plans::{
    PickLineProps, PickPersonProps, PickPlanProps, PlanPickerBody, PlanPickerProps,
};
use desktop_model::props::Action;
use gpui_kit::base::FocusTrapElement as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::live_region::LiveRegion;
use gpui_kit::component::{Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, Div, FontWeight, IntoElement, KeyDownEvent, ParentElement, Pixels, Role,
    ScrollHandle, SharedString, Styled, TestSupportExt as _, Window, div, prelude::*, px,
};

use crate::brand::{self, Palette, color as c};
use crate::hot_bridge::{UiCallback, UiSlots};
use crate::parts;
use crate::plan_keys::focus_of;
use crate::plans::said;
use crate::widgets::{ProviderIcon, UiIcon};

const WIDTH: f32 = 380.;

/// The highest the lines of plans get: seven of them. The others are scrolled to.
const LINES: f32 = 340.;

/// The plans and the line below them: one of these lines at most has a ground.
const LINES_GROUP: &str = "plan-pick-lines";

/// The panel, for a list of this width.
pub(crate) fn picker(
    p: &PlanPickerProps,
    list: Pixels,
    slots: &mut UiSlots,
    on_action: &UiCallback<Action>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let pal = brand::palette(cx);
    let focus = focus_of("plan-picker-focus", window, cx);
    let field = |slots: &mut UiSlots, name: &str| div().w_full().children(slots.try_take(name));
    let body = match &p.body {
        PlanPickerBody::Plans(b) => {
            let search = field(slots, "plan-pick-search");
            plans(b, search, &pal, on_action, window, cx)
        }
        PlanPickerBody::Person(b) => {
            let what = field(slots, "plan-pick-what");
            vec![person(b, what, &pal, on_action)]
        }
    };
    let (keys, on_return) = (on_action.clone(), p.on_return.clone());
    v_flex()
        .id("plan-picker")
        .test_support()
        .track_focus(&focus)
        .role(Role::Dialog)
        .aria_label(SharedString::from(p.spoken.clone()))
        .occlude()
        .w(px(WIDTH).min(list - px(20.)))
        .max_h(window.viewport_size().height - px(16.))
        .rounded(brand::RADIUS_OVERLAY)
        .bg(brand::floating_bg(pal.dark))
        .border_1()
        .border_color(brand::floating_rim(pal.dark))
        .shadow_lg()
        .on_any_mouse_down(|_, window, cx| {
            cx.stop_propagation();
            window.prevent_default();
        })
        .on_key_down(move |ev: &KeyDownEvent, window, cx| {
            let action = match ev.keystroke.key.as_str() {
                _ if ev.keystroke.modifiers.modified() => return,
                "up" => Some(Action::StepPlanGesture { down: false }),
                "down" => Some(Action::StepPlanGesture { down: true }),
                "enter" if ev.is_held => None,
                "enter" => on_return.clone(),
                _ => return,
            };
            cx.stop_propagation();
            if let Some(action) = action {
                keys.emit(action, window, cx);
            }
        })
        .child(
            v_flex()
                .flex_none()
                .px_4()
                .pt_3()
                .child(
                    div()
                        .text_size(brand::TEXT_13)
                        .line_height(px(21.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c(pal.ink))
                        .child(p.title.clone()),
                )
                .child(said(&p.about, &pal)),
        )
        .children(body)
        .focus_trap("plan-picker", &focus)
        .into_any_element()
}

/// The search, the plans, and "Something a person does…" under a thin line.
fn plans(
    b: &PickPlanProps,
    search: Div,
    pal: &Palette,
    on_action: &UiCallback<Action>,
    window: &mut Window,
    cx: &mut App,
) -> Vec<AnyElement> {
    // What the search says stands above the plans, and is scrolled with them.
    let above = usize::from(b.message.is_some());
    let at = b.lines.iter().position(|l| l.at).map(|at| at + above);
    let scroll = lines_scroll((&b.search, b.message.as_deref()), at, window, cx);
    // What the keys are at is read while the field keeps the focus.
    let mut all = b.lines.iter().chain(&b.person);
    let now = all.find(|l| l.at).map(|l| l.spoken.clone());
    let now = b.message.clone().or(now).unwrap_or_default();
    let message = b.message.clone().map(|text| {
        let spoken = SharedString::from(text.clone());
        parts::quiet(text, pal)
            .id("plan-pick-message")
            .test_support()
            .role(Role::Label)
            .aria_label(spoken)
            .px(px(9.))
            .py(px(5.))
    });
    let lines = v_flex()
        .id("plan-pick-lines")
        .test_support()
        .role(Role::ListBox)
        .aria_label(SharedString::from(b.search_hint.clone()))
        // The panel keeps its height, and its place, while the search makes the list shorter.
        .min_h(scroll.bounds().size.height)
        .max_h(px(LINES))
        .p(px(5.))
        .gap(px(1.))
        .overflow_y_scroll()
        .track_scroll(&scroll)
        .children(message)
        .children(b.lines.iter().map(|l| plan(l, pal, on_action)));
    let person = b.person.as_ref().map(|l| {
        let line = line(l, pal, on_action)
            .h(px(30.))
            .gap(px(8.))
            .child(UiIcon::new("user", 13.))
            .child(name(l, pal).font_weight(FontWeight::NORMAL).flex_1())
            .children(mark(l));
        let rule = div().h(px(1.)).mx(px(6.)).bg(c(pal.line));
        v_flex()
            .flex_none()
            .child(rule)
            .child(div().p(px(5.)).child(line))
    });
    let said = LiveRegion::new("plan-pick-now", now);
    vec![
        div()
            .flex_none()
            .px_4()
            .pt_2()
            .pb_1()
            .child(search)
            .into_any_element(),
        v_flex()
            .group(LINES_GROUP)
            .min_h_0()
            .child(lines)
            .children(person)
            .into_any_element(),
        said.absolute()
            .size_0()
            .overflow_hidden()
            .into_any_element(),
    ]
}

/// The scroll of the lines: at the top after a new search or message, and as far as the line that
/// the keys went to needs to be in view. A window of another height begins again.
fn lines_scroll(
    (search, message): (&str, Option<&str>),
    at: Option<usize>,
    window: &mut Window,
    cx: &mut App,
) -> ScrollHandle {
    let name = format!("plan-pick-scroll-{:?}", window.viewport_size().height);
    let kept = window.use_keyed_state(SharedString::from(name), cx, |_, _| {
        let shown: Shown = Default::default();
        (ScrollHandle::new(), Rc::new(RefCell::new(shown)))
    });
    let (scroll, shown) = kept.read(cx).clone();
    let now = (search.to_owned(), message.map(str::to_owned), at);
    let before = shown.replace(now.clone());
    if (&before.0, &before.1) != (&now.0, &now.1) {
        scroll.set_offset(Default::default());
    }
    if let Some(at) = at.filter(|_| before != now) {
        scroll.scroll_to_item(at);
    }
    scroll
}

/// The search, the message and the line of the keys that the lines were last drawn with.
type Shown = (String, Option<String>, Option<usize>);

/// A line of the picker. The one the keys are at has a ground, and gives it up while the mouse is
/// at another one. A grey line is read with its reason, and a press on it does nothing.
fn line(
    l: &PickLineProps,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> impl IntoElement + ParentElement + Styled {
    let (cb, action) = (on_action.clone(), l.action.clone());
    let ground = c(pal.surface_2);
    let id = l.file.as_deref().unwrap_or("person");
    h_flex()
        .id(SharedString::from(format!("plan-pick-{id}")))
        .test_support()
        .role(Role::ListBoxOption)
        .aria_label(SharedString::from(l.spoken.clone()))
        .aria_selected(l.at)
        .flex_none()
        .px(px(9.))
        .items_center()
        .rounded(brand::RADIUS_ROW)
        .when(l.at, |el| {
            el.bg(ground)
                .group_hover(LINES_GROUP, |st| st.bg(ground.opacity(0.)))
        })
        .when(l.can, |el| {
            el.cursor_pointer().hover(move |st| st.bg(ground))
        })
        .on_click(move |ev, window, cx| {
            cx.stop_propagation();
            if let Some(action) = action.as_ref().filter(|_| parts::is_first(ev)) {
                cb.emit(action.clone(), window, cx);
            }
        })
}

fn name(l: &PickLineProps, pal: &Palette) -> Div {
    div()
        .min_w_0()
        .truncate()
        .text_size(brand::TEXT_12)
        .line_height(px(19.5))
        .map(|el| match l.can {
            true => el.font_weight(FontWeight::MEDIUM).text_color(c(pal.ink)),
            false => el.text_color(c(pal.ink_2)),
        })
        .child(l.name.clone())
}

/// Return does what the line says.
fn mark(l: &PickLineProps) -> Option<UiIcon> {
    (l.at && l.action.is_some()).then(|| UiIcon::new("return", 14.))
}

/// A plan with the sign of its tool, and where it stands or why it can't be chosen.
fn plan(l: &PickLineProps, pal: &Palette, on_action: &UiCallback<Action>) -> AnyElement {
    let sign = match &l.agent {
        Some(tool) => ProviderIcon::new(tool.clone(), 14.).into_any_element(),
        None => UiIcon::muted("docs", 14.).into_any_element(),
    };
    line(l, pal, on_action)
        .py(px(5.))
        .gap(px(9.))
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(26.))
                .rounded(brand::RADIUS_CONTROL)
                .bg(brand::avatar_well(pal.dark))
                .when(!l.can, |el| el.opacity(0.5))
                .child(sign),
        )
        .child(
            v_flex().flex_1().min_w_0().child(name(l, pal)).child(
                div()
                    .text_size(px(11.))
                    .line_height(px(18.))
                    .text_color(c(pal.ink_2))
                    .child(l.under.clone()),
            ),
        )
        .children(mark(l))
        .into_any_element()
}

/// Return and Space on a button are its own, and not what Return does in the field.
fn own_keys(buttons: Div) -> Div {
    buttons.on_key_down(|ev: &KeyDownEvent, _, cx| {
        if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
            cx.stop_propagation();
        }
    })
}

/// Who does it, and what.
fn person(
    b: &PickPersonProps,
    what: Div,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let label = |text: &str| parts::quiet(text.to_owned(), pal).line_height(px(19.5));
    let who = b.who.iter().find(|w| w.chosen).map(|w| w.name.clone());
    let who = who.unwrap_or_default();
    let trigger = Button::new("plan-pick-who")
        .outline()
        .accessibility_label(format!("{}: {who}", b.who_label))
        .w_full()
        .h(px(30.))
        .px(px(10.))
        .rounded(brand::RADIUS_CONTROL)
        .child(
            h_flex()
                .w_full()
                .justify_between()
                .text_size(brand::TEXT_12)
                .child(who)
                .child(UiIcon::new("chevron-down", 12.)),
        );
    let all = b.who.iter().map(|w| (w.name.clone(), w.action.clone()));
    let small = |button: Button| button.h(px(28.)).px_3();
    let save = Button::new("plan-pick-save").small().label(b.save.clone());
    let (cb, on_save) = (on_action.clone(), b.on_save.clone());
    v_flex()
        .px_4()
        .pt_3()
        .pb_4()
        .gap_3()
        .child(
            own_keys(v_flex())
                .gap_1()
                .child(label(&b.who_label))
                .child(parts::action_menu(trigger, all.collect(), on_action)),
        )
        .child(v_flex().gap_1().child(label(&b.what_label)).child(what))
        .children(b.message.clone().map(|text| {
            let spoken = SharedString::from(text.clone());
            parts::quiet(text, pal)
                .id("plan-pick-message")
                .test_support()
                .role(Role::Status)
                .aria_label(spoken)
        }))
        .child(
            own_keys(h_flex())
                .justify_end()
                .gap_2()
                .child(small(parts::ghost(
                    "plan-pick-back",
                    b.back.clone(),
                    Action::PickPerson { open: false },
                    on_action,
                )))
                .child(small(save).primary().disabled(on_save.is_none()).on_click(
                    move |_, window, cx| {
                        if let Some(action) = &on_save {
                            cb.emit(action.clone(), window, cx);
                        }
                    },
                )),
        )
        .into_any_element()
}
