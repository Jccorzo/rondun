//! History: one line per piece of work that ended.

use desktop_model::props::{Action, HistoryProps};
use gpui_kit::component::v_flex;
use gpui_kit::{
    AnyElement, App, IntoElement, ParentElement as _, Styled as _, Window, div, prelude::*,
};

use crate::brand::Palette;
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
    div()
        .id("history")
        .size_full()
        .overflow_y_scroll()
        .child(
            v_flex()
                .w_full()
                .child(
                    v_flex()
                        .px_4()
                        .pt_4()
                        .pb_2()
                        .gap_1()
                        .child(parts::title("History", pal))
                        .child(parts::quiet(props.sentence.clone(), pal)),
                )
                .when_some(props.empty.as_ref(), |el, e| {
                    el.child(parts::empty(e, Action::ShowNow, pal, &on_action))
                })
                .children(props.rows.iter().map(|r| now::row(r, pal, &on_action))),
        )
        .into_any_element()
}
