//! Sessions (History): completed and handed-over sessions, kept for 14 days.

use desktop_model::props::{Action, HistoryProps};
use desktop_model::saved::SavedProps;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, IntoElement, ParentElement as _, Styled as _, TestSupportExt as _, Window,
    div, prelude::*,
};

use crate::brand::{self, Palette, color as c};
use crate::hot_bridge::{UiCallback, UiSlots};
use crate::{now, parts};

#[hot_ui::hot_ui]
pub fn render_history(
    props: &HistoryProps,
    pal: &Palette,
    _slots: &mut UiSlots,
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
            if props.empty.is_some() {
                ""
            } else {
                &props.sentence
            },
            false,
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
                        .when(
                            props.empty.is_some() && props.saved.weeks.is_empty(),
                            |el| el.h_full(),
                        )
                        .when(
                            props.empty.is_none() || !props.saved.weeks.is_empty(),
                            |el| el.child(saved(&props.saved, pal)),
                        )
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
                        .children(props.rows.iter().map(|r| now::row(r, pal, &on_action))),
                ),
        )
        .into_any_element()
}

/// "Saved": this week and the 4 before, numbers only.
fn saved(props: &SavedProps, pal: &Palette) -> AnyElement {
    v_flex()
        .id("saved")
        .px_5()
        .py_3()
        .gap_3()
        .border_b_1()
        .border_color(c(pal.line))
        .child(parts::title("Saved", pal))
        .when_some(props.empty.clone(), |el, e| {
            el.child(
                div()
                    .id("saved-empty")
                    .test_support()
                    .role(gpui_kit::Role::Status)
                    .aria_label(gpui_kit::SharedString::from(e.clone()))
                    .child(parts::quiet(e, pal)),
            )
        })
        .children(props.weeks.iter().map(|w| {
            v_flex()
                .id(gpui_kit::SharedString::from(format!("saved-{}", w.week)))
                .test_support()
                .role(gpui_kit::Role::Group)
                .aria_label(gpui_kit::SharedString::from(format!(
                    "{}: {}",
                    w.title, w.headline
                )))
                .gap_1()
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .text_size(brand::TEXT_12)
                                .text_color(c(pal.ink))
                                .child(w.title.clone()),
                        )
                        .child(parts::quiet(w.headline.clone(), pal)),
                )
                .children(w.lines.iter().map(|l| {
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .w(gpui_kit::px(220.))
                                .child(parts::quiet(l.label.clone(), pal)),
                        )
                        .child(
                            div()
                                .text_size(brand::TEXT_12)
                                .text_color(c(pal.ink))
                                .child(l.value.clone()),
                        )
                }))
        }))
        .into_any_element()
}
