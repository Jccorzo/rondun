//! The first open: one sentence, a picture of a lane with a joint, three promises, one button.

use desktop_model::props::{Action, LaneProps, WelcomeProps};
use desktop_model::style::Tone;
use gpui_kit::component::v_flex;
use gpui_kit::{
    AnyElement, App, FontWeight, IntoElement, ParentElement as _, Styled as _, Window, div,
    prelude::*, px,
};

use crate::brand::{Palette, color as c};
use crate::hot_bridge::{UiCallback, UiSlots};
use crate::parts;
use crate::widgets::Lane;

#[hot_ui::hot_ui]
pub fn render_welcome(
    props: &WelcomeProps,
    pal: &Palette,
    _slots: &mut UiSlots,
    on_action: UiCallback<Action>,
    _window: &mut Window,
    _cx: &mut App,
) -> AnyElement {
    let demo = LaneProps {
        tone: Tone::Ink,
        head: 0.55,
        dashed: false,
        joint: true,
        pulse: false,
    };
    div()
        .id("welcome")
        .size_full()
        .overflow_y_scroll()
        .child(
            v_flex()
                .max_w(px(600.))
                .mx_auto()
                .px_6()
                .py_8()
                .gap_5()
                .child(
                    div()
                        .text_size(px(20.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c(pal.ink))
                        .child(props.title.clone()),
                )
                .child(parts::body(props.lead.clone(), pal).text_color(c(pal.ink_2)))
                .child(
                    v_flex()
                        .gap_2()
                        .p_4()
                        .rounded(crate::brand::RADIUS_PANEL)
                        .border_1()
                        .border_color(c(pal.line))
                        .child(Lane::new("welcome-lane", demo, true, 0.9))
                        .child(parts::quiet(props.caption.clone(), pal)),
                )
                .child(
                    v_flex()
                        .gap_3()
                        .children(props.promises.iter().map(|(line, text)| {
                            v_flex()
                                .gap_1()
                                .child(
                                    div()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(c(pal.ink))
                                        .child(line.clone()),
                                )
                                .child(parts::quiet(text.clone(), pal))
                        })),
                )
                .child(
                    v_flex()
                        .gap_2()
                        .items_start()
                        .child(parts::primary(
                            "look-for-tools",
                            props.button.clone(),
                            Action::LookForTools,
                            &on_action,
                        ))
                        .child(parts::quiet(props.button_note.clone(), pal)),
                ),
        )
        .into_any_element()
}
