//! Sessions (History): completed and handed-over sessions, kept for 14 days.

use desktop_model::props::{Action, HistoryProps};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, IntoElement, ParentElement as _, Styled as _, TestSupportExt as _, Window,
    div, prelude::*,
};

use crate::brand::{Palette, color as c};
use crate::hot_bridge::{UiCallback, UiSlots};
use crate::{now, parts};

#[hot_ui::hot_ui]
pub fn render_history(
    props: &HistoryProps,
    pal: &Palette,
    slots: &mut UiSlots,
    on_action: UiCallback<Action>,
    _window: &mut Window,
    _cx: &mut App,
) -> AnyElement {
    v_flex()
        .id("history")
        .size_full()
        .child(now::sessions_header(
            false,
            (props.live_count, props.history_count),
            "",
            (props.history_count > 0).then(|| {
                div()
                    .w(gpui_kit::px(224.))
                    .min_w_0()
                    .children(slots.try_take("history-search"))
                    .into_any_element()
            }),
            pal,
            &on_action,
        ))
        .child(
            div()
                .id("history-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(
                    v_flex()
                        .w_full()
                        .when(props.empty.is_some(), |el| el.h_full())
                        .when(props.history_count > 0 && props.days.is_empty(), |el| {
                            el.child(
                                div()
                                    .id("history-no-match")
                                    .test_support()
                                    .role(gpui_kit::Role::Status)
                                    .aria_label("No matching sessions")
                                    .px_6()
                                    .py_3()
                                    .child(parts::quiet("No matching sessions", pal)),
                            )
                        })
                        .when_some(props.empty.as_ref(), |el, e| {
                            el.child(now::session_empty(
                                "history",
                                &e.title,
                                &e.text,
                                parts::plain(
                                    "empty-button",
                                    "View live sessions",
                                    Action::ShowNow,
                                    &on_action,
                                ),
                                pal,
                            ))
                        })
                        .children(props.days.iter().map(|day| {
                            v_flex()
                                .w_full()
                                .pb_2()
                                .child(
                                    h_flex()
                                        .mx_6()
                                        .py_2()
                                        .gap_2()
                                        .items_center()
                                        .child(
                                            parts::quiet(day.label.clone(), pal)
                                                .font_weight(gpui_kit::FontWeight::SEMIBOLD),
                                        )
                                        .child(div().flex_1().h(gpui_kit::px(1.)).bg(c(pal.line))),
                                )
                                .children(
                                    day.rows
                                        .iter()
                                        .map(|r| now::row_line(r, pal, &on_action, true)),
                                )
                        })),
                ),
        )
        .into_any_element()
}
