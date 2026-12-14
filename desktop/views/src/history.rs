//! Sessions (History): completed and handed-over sessions, kept for 14 days.

use desktop_model::props::{Action, HistoryProps};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, IntoElement, ParentElement as _, Styled as _, Window, div, prelude::*,
};

use crate::brand::{Palette, color as c};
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
        .child(
            h_flex()
                .px_5()
                .py_3()
                .gap_3()
                .items_center()
                .border_b_1()
                .border_color(c(pal.line))
                .child(parts::title("Sessions", pal))
                .child(now::sessions_tabs(
                    false,
                    props.live_count,
                    props.history_count,
                    pal,
                    &on_action,
                ))
                .child(div().flex_1())
                .child(parts::quiet(props.sentence.clone(), pal)),
        )
        .child(
            div()
                .id("history-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(
                    v_flex()
                        .w_full()
                        .when_some(props.empty.as_ref(), |el, e| {
                            el.child(parts::empty(e, Action::ShowNow, pal, &on_action))
                        })
                        .children(props.rows.iter().map(|r| now::row(r, pal, &on_action))),
                ),
        )
        .into_any_element()
}
