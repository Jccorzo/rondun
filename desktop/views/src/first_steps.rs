//! Waiting for a session: "connected" is not yet "working". Each step turns to Done only when
//! the real event arrives.

use desktop_model::props::{Action, FirstStepsProps};
use desktop_model::style::Tone;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, FontWeight, IntoElement, ParentElement as _, Role, SharedString, Styled as _,
    TestSupportExt as _, Window, div, prelude::*, px,
};

use crate::brand::{self, Palette, color as c};
use crate::hot_bridge::{UiCallback, UiSlots};
use crate::parts;
use crate::widgets::ProviderAvatar;

#[hot_ui::hot_ui]
pub fn render_first_steps(
    props: &FirstStepsProps,
    pal: &Palette,
    _slots: &mut UiSlots,
    on_action: UiCallback<Action>,
    _window: &mut Window,
    _cx: &mut App,
) -> AnyElement {
    let ok = pal.signal(Tone::Ok);
    div()
        .id("first-steps")
        .size_full()
        .overflow_y_scroll()
        .child(
            v_flex()
                .p_5()
                .gap_4()
                .max_w(px(620.))
                .child(
                    h_flex()
                        .gap_3()
                        .items_center()
                        .child(ProviderAvatar::card(props.agent_word.clone(), false))
                        .child(
                            v_flex()
                                .gap(px(2.))
                                .child(parts::title(format!("Waiting for {}", props.tool), pal))
                                .child(parts::quiet(
                                    format!(
                                        "Open {} and ask for something small. Each step turns to Done when its real event arrives.",
                                        props.tool
                                    ),
                                    pal,
                                )),
                        ),
                )
                .child(v_flex().gap_2().children(props.steps.iter().enumerate().map(|(i, s)| {
                    let state = if s.done { "Done" } else { "Waiting" };
                    h_flex()
                        .id(("step", i))
                        .test_support()
                        .role(Role::ListItem)
                        .aria_label(SharedString::from(format!("{}: {state}", s.text)))
                        .gap_3()
                        .items_center()
                        .px_3()
                        .h(px(40.))
                        .rounded(brand::RADIUS_PANEL)
                        .border_1()
                        .border_color(c(pal.line))
                        .child(if s.done {
                            div().size(px(10.)).rounded_full().bg(c(ok.mark))
                        } else {
                            div()
                                .size(px(10.))
                                .rounded_full()
                                .border_1()
                                .border_dashed()
                                .border_color(c(pal.off))
                        })
                        .child(parts::body(s.text.clone(), pal).flex_1())
                        .child(
                            div()
                                .text_size(brand::TEXT_12)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if s.done { c(ok.text) } else { c(pal.ink_3) })
                                .child(state),
                        )
                })))
                .child(
                    v_flex()
                        .gap_2()
                        .child(parts::heading("If nothing arrives, check the connection", pal))
                        .child(parts::list(&props.checks, "·", pal)),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .child(parts::plain(
                            "first-steps-now",
                            "Show Sessions",
                            Action::ShowNow,
                            &on_action,
                        ))
                        .child(parts::ghost(
                            "first-steps-tools",
                            "Back to Providers",
                            Action::ShowTools,
                            &on_action,
                        )),
                ),
        )
        .into_any_element()
}
