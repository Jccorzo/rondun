//! One piece of work: where it stands, and Continue. Continue says what moves to the other tool
//! and what does not before anything moves, then waits for the real start.

use desktop_model::props::{Action, ContinuePhase, ContinueProps, WorkProps};
use desktop_model::style::Tone;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, FontWeight, IntoElement, ParentElement as _, Role, SharedString, Styled as _,
    TestSupportExt as _, Window, div, prelude::*, px,
};

use crate::brand::{self, Palette, color as c};
use crate::hot_bridge::{UiCallback, UiSlots};
use crate::parts;
use crate::widgets::{Lane, StateChip};

fn continue_panel(
    p: &ContinueProps,
    read_only: bool,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let panel = v_flex()
        .id("continue")
        .test_support()
        .role(Role::Region)
        .aria_label("Continue")
        .gap_3()
        .p_4()
        .rounded(brand::RADIUS_PANEL)
        .border_1()
        .border_color(c(pal.line))
        .bg(c(pal.surface));
    if p.phase == ContinuePhase::Closed {
        return if p.allowed && !read_only {
            panel
                .child(parts::heading("Continue in another tool", pal))
                .child(parts::quiet(
                    "Another tool picks the work up from its last save point. You see what moves before anything moves.",
                    pal,
                ))
                .child(h_flex().child(parts::primary(
                    "open-continue",
                    "Continue in another tool…",
                    Action::OpenContinue,
                    on_action,
                )))
                .into_any_element()
        } else {
            panel
                .child(parts::heading("Continue in another tool", pal))
                .child(parts::quiet(
                    if read_only {
                        "agent-sync on this computer is not answering, so nothing can move now."
                            .to_owned()
                    } else {
                        p.refused.clone()
                    },
                    pal,
                ))
                .into_any_element()
        };
    }
    let picking = p.phase == ContinuePhase::Picking;
    let any_picked = p.tools.iter().any(|t| t.selected);
    let tools = v_flex()
        .gap_1()
        .children(p.tools.iter().enumerate().map(|(i, t)| {
            let cb = on_action.clone();
            let word = t.word.clone();
            let enabled = t.enabled && picking;
            h_flex()
                .id(("tool-choice", i))
                .test_support()
                .role(Role::RadioButton)
                .aria_label(SharedString::from(t.name.clone()))
                .gap_2()
                .items_center()
                .h(px(28.))
                .when(enabled, |el| {
                    el.cursor_pointer().on_click(move |_, window, cx| {
                        cb.emit(Action::PickTool(word.clone()), window, cx)
                    })
                })
                .child(
                    div()
                        .size(px(14.))
                        .rounded_full()
                        .border_1()
                        .border_color(c(if t.enabled { pal.line_strong } else { pal.line }))
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(t.selected, |el| {
                            el.child(div().size(px(6.)).rounded_full().bg(c(pal.ink)))
                        }),
                )
                .child(
                    div()
                        .text_color(c(if t.enabled { pal.ink } else { pal.ink_3 }))
                        .child(t.name.clone()),
                )
                .when(!t.reason.is_empty(), |el| {
                    el.child(
                        div()
                            .text_size(brand::TEXT_12)
                            .text_color(c(pal.ink_3))
                            .child(t.reason.clone()),
                    )
                })
        }));
    let moves = h_flex()
        .gap_6()
        .items_start()
        .child(
            v_flex()
                .flex_1()
                .gap_2()
                .child(parts::heading("The new tool gets", pal))
                .child(parts::list(&p.gets, "+", pal)),
        )
        .child(
            v_flex()
                .flex_1()
                .gap_2()
                .child(parts::heading("It does not get", pal))
                .child(parts::list(&p.not_gets, "–", pal)),
        );
    let tone = match p.phase {
        ContinuePhase::Continued => Some(Tone::Ok),
        ContinuePhase::Failed => Some(Tone::Stop),
        ContinuePhase::Cancelled => Some(Tone::Off),
        ContinuePhase::Waiting | ContinuePhase::Offering | ContinuePhase::Cancelling => {
            Some(Tone::Wait)
        }
        ContinuePhase::Picking | ContinuePhase::Closed => None,
    };
    let cancel_cb = on_action.clone();
    let start_cb = on_action.clone();
    let buttons = h_flex()
        .gap_2()
        .when(picking, |el| {
            el.child(
                Button::new("start-continue")
                    .primary()
                    .small()
                    .label("Continue")
                    .disabled(!any_picked || read_only)
                    .on_click(move |_, window, cx| {
                        start_cb.emit(Action::StartContinue, window, cx)
                    }),
            )
        })
        .when(
            matches!(p.phase, ContinuePhase::Waiting) && !p.command.is_empty(),
            |el| {
                el.child(parts::primary(
                    "open-terminal",
                    p.terminal_button.clone(),
                    Action::OpenTerminal,
                    on_action,
                ))
            },
        )
        .when(
            matches!(p.phase, ContinuePhase::Offering | ContinuePhase::Cancelling),
            |el| {
                el.child(
                    Button::new("continue-busy")
                        .outline()
                        .small()
                        .label("Please wait")
                        .loading(true)
                        .disabled(true),
                )
            },
        )
        .when(
            matches!(p.phase, ContinuePhase::Picking | ContinuePhase::Waiting),
            |el| {
                el.child(
                    Button::new("cancel-continue")
                        .ghost()
                        .small()
                        .label(if picking {
                            "Cancel"
                        } else {
                            "Cancel the handover"
                        })
                        .on_click(move |_, window, cx| {
                            cancel_cb.emit(Action::CancelContinue, window, cx)
                        }),
                )
            },
        );
    let command = (!p.command.is_empty()).then(|| {
        v_flex()
            .gap_1()
            .child(parts::quiet("Or run it yourself:", pal))
            .child(parts::copyable(
                "continue-command",
                &p.command,
                pal,
                on_action,
            ))
    });
    let message = tone
        .filter(|_| !p.message.is_empty())
        .map(|tone| parts::banner("continue-message", &p.message, tone, pal));
    if picking {
        // Choosing: what moves and what doesn't come before the button.
        panel
            .child(parts::heading("Continue with", pal))
            .child(tools)
            .child(moves)
            .children(command)
            .child(buttons)
    } else {
        // After Continue: where it stands comes first.
        panel
            .child(parts::heading("Continue with", pal))
            .children(message)
            .child(buttons)
            .children(command)
            .child(tools)
            .child(moves)
    }
    .into_any_element()
}

#[hot_ui::hot_ui]
pub fn render_work(
    props: &WorkProps,
    pal: &Palette,
    _slots: &mut UiSlots,
    on_action: UiCallback<Action>,
    _window: &mut Window,
    _cx: &mut App,
) -> AnyElement {
    let head: AnyElement = match &props.row {
        Some(r) => v_flex()
            .gap_3()
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(StateChip::new(r.style.clone(), r.lane.pulse))
                    .child(parts::title(r.title.clone(), pal).min_w_0().truncate()),
            )
            .child(Lane::new("work-lane", r.lane.clone(), true, 0.))
            .child(
                h_flex()
                    .justify_between()
                    .text_size(brand::TEXT_12)
                    .text_color(c(pal.ink_3))
                    .child("2 hours ago")
                    .child("now"),
            )
            .into_any_element(),
        None => parts::quiet("This work is no longer on the board.", pal).into_any_element(),
    };
    let facts = v_flex()
        .gap_1()
        .children(props.facts.iter().map(|(label, value)| {
            h_flex()
                .gap_3()
                .items_start()
                .child(
                    div()
                        .w(px(110.))
                        .flex_none()
                        .text_size(brand::TEXT_12)
                        .text_color(c(pal.ink_3))
                        .child(label.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .font_weight(FontWeight::NORMAL)
                        .text_color(c(pal.ink))
                        .child(value.clone()),
                )
        }));
    div()
        .id("work")
        .size_full()
        .overflow_y_scroll()
        .child(
            v_flex()
                .p_4()
                .gap_4()
                .child(h_flex().child(parts::ghost(
                    "work-back",
                    "← Back",
                    Action::Back,
                    &on_action,
                )))
                .child(head)
                .child(facts)
                .when_some(props.plan.clone(), |el, (path, full)| {
                    el.child(
                        h_flex()
                            .gap_3()
                            .items_center()
                            .child(
                                div()
                                    .w(px(110.))
                                    .flex_none()
                                    .text_size(brand::TEXT_12)
                                    .text_color(c(pal.ink_3))
                                    .child("Plan"),
                            )
                            .child(parts::mono(path, pal).min_w_0().truncate())
                            .child(parts::plain(
                                "open-plan",
                                "Open",
                                Action::OpenPath(full),
                                &on_action,
                            )),
                    )
                })
                .child(continue_panel(
                    &props.cont,
                    props.read_only,
                    pal,
                    &on_action,
                )),
        )
        .into_any_element()
}
