//! Now: what the agents are doing, and whether one needs you, in one look. Rows that need you
//! are on top.

use desktop_model::now::Order;
use desktop_model::props::{Action, NowProps, RowProps};
use desktop_model::style::Tone;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, FontWeight, IntoElement, ParentElement as _, Role, SharedString, Styled as _,
    TestSupportExt as _, Window, div, prelude::*, px,
};

use crate::brand::{self, Palette, color as c};
use crate::hot_bridge::{UiCallback, UiSlots};
use crate::parts;
use crate::widgets::{Lane, StateChip};

/// One piece of work: its state, title, tool and project, its lane, and its times. Pressing it
/// opens the work.
pub fn row(r: &RowProps, pal: &Palette, on_action: &UiCallback<Action>) -> AnyElement {
    let cb = on_action.clone();
    let id = r.id.clone();
    h_flex()
        .id(SharedString::from(format!("row-{}", r.id)))
        .test_support()
        .role(Role::Button)
        .aria_label(SharedString::from(r.spoken.clone()))
        .h(px(56.))
        .px_4()
        .gap_3()
        .items_center()
        .border_b_1()
        .border_color(c(pal.line))
        .cursor_pointer()
        .hover(|s| s.bg(c(pal.surface)))
        .on_click(move |_, window, cx| cb.emit(Action::OpenWork(id.clone()), window, cx))
        .child(
            h_flex()
                .w(px(190.))
                .flex_none()
                .child(StateChip::new(r.style.clone(), r.lane.pulse)),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c(pal.ink))
                        .truncate()
                        .child(r.title.clone()),
                )
                .child(parts::quiet(format!("{} · {}", r.tool, r.project), pal).truncate()),
        )
        .child(div().w(px(170.)).flex_none().child(Lane::new(
            format!("lane-{}", r.id),
            r.lane.clone(),
            false,
            0.,
        )))
        .child(
            v_flex()
                .w(px(120.))
                .flex_none()
                .items_end()
                .gap(px(2.))
                .child(parts::quiet(r.since.clone(), pal))
                .child(
                    div()
                        .text_size(brand::TEXT_12)
                        .text_color(c(pal.ink_3))
                        .child(r.when.clone()),
                ),
        )
        .into_any_element()
}

#[hot_ui::hot_ui]
pub fn render_now(
    props: &NowProps,
    pal: &Palette,
    _slots: &mut UiSlots,
    on_action: UiCallback<Action>,
    _window: &mut Window,
    _cx: &mut App,
) -> AnyElement {
    let order = |label: &'static str, o: Order| {
        let cb = on_action.clone();
        Button::new(SharedString::from(format!("order-{label}")))
            .ghost()
            .xsmall()
            .label(label)
            .selected(props.order == o)
            .on_click(move |_, window, cx| cb.emit(Action::SetOrder(o), window, cx))
    };
    let dim = props.look.stale_since.is_some();
    let list: AnyElement = if props.look.loading {
        parts::loading_rows(4, pal)
    } else if let Some(e) = &props.empty {
        parts::empty(e, Action::ShowTools, pal, &on_action)
    } else {
        v_flex()
            .w_full()
            .when(dim, |el| el.opacity(0.6))
            .children(props.groups.iter().map(|g| {
                v_flex()
                    .w_full()
                    .child(
                        h_flex()
                            .px_4()
                            .pt_4()
                            .pb_1()
                            .gap_2()
                            .child(parts::heading(g.title.clone(), pal))
                            .child(
                                div()
                                    .text_size(brand::TEXT_12)
                                    .text_color(c(pal.ink_3))
                                    .child(g.rows.len().to_string()),
                            ),
                    )
                    .children(g.rows.iter().map(|r| row(r, pal, &on_action)))
            }))
            .into_any_element()
    };
    v_flex()
        .size_full()
        .when_some(props.files_need.clone(), |el, text| {
            el.child(
                h_flex()
                    .px_4()
                    .pt_3()
                    .gap_2()
                    .items_center()
                    .child(div().flex_1().child(parts::banner(
                        "files-need",
                        &text,
                        Tone::Stop,
                        pal,
                    )))
                    .child(parts::plain(
                        "open-files",
                        "Open Files",
                        Action::ShowFiles,
                        &on_action,
                    )),
            )
        })
        .child(
            h_flex()
                .px_4()
                .pt_3()
                .gap_2()
                .items_center()
                .child(div().flex_1().children(parts::look_line(&props.look, pal)))
                .child(order("Needs you first", Order::NeedsYouFirst))
                .child(order("By project", Order::ByProject)),
        )
        .child(
            div()
                .id("now-list")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(list),
        )
        .into_any_element()
}
