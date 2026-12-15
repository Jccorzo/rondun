//! Providers: what coding providers are installed on this computer, what each one reports,
//! and Connect / Disconnect (with full file diff review before changing anything).

use desktop_model::props::{Action, ToolsProps};
use desktop_model::style::Tone;
use gpui_kit::component::{Disableable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, FontWeight, IntoElement, ParentElement as _, Role, SharedString, Styled as _,
    TestSupportExt as _, Window, div, prelude::*, px,
};

use crate::brand::{self, Palette, color as c};
use crate::hot_bridge::{UiCallback, UiSlots};
use crate::parts;
use crate::widgets::ProviderAvatar;

#[hot_ui::hot_ui]
pub fn render_tools(
    props: &ToolsProps,
    pal: &Palette,
    _slots: &mut UiSlots,
    on_action: UiCallback<Action>,
    _window: &mut Window,
    _cx: &mut App,
) -> AnyElement {
    let rows: AnyElement = if props.look.loading {
        parts::loading_rows(4, pal)
    } else {
        v_flex()
            .gap_3()
            .children(props.rows.iter().map(|t| {
                let s = pal.signal(t.tone);
                let button: AnyElement = if t.can_connect {
                    parts::primary(
                        SharedString::from(format!("connect-{}", t.word)),
                        "Connect…",
                        Action::Connect(t.word.clone()),
                        &on_action,
                    )
                    .into_any_element()
                } else if t.can_disconnect {
                    parts::plain(
                        SharedString::from(format!("disconnect-{}", t.word)),
                        "Disconnect…",
                        Action::Disconnect(t.word.clone()),
                        &on_action,
                    )
                    .into_any_element()
                } else {
                    parts::plain(
                        SharedString::from(format!("connect-{}", t.word)),
                        "Connect…",
                        Action::Connect(t.word.clone()),
                        &on_action,
                    )
                    .disabled(true)
                    .into_any_element()
                };
                let actions = h_flex()
                    .gap_2()
                    .items_center()
                    .flex_none()
                    .when(t.can_approve, |el| {
                        el.child(
                            parts::primary(
                                SharedString::from(format!("approve-{}", t.word)),
                                "Approve in Codex",
                                Action::ApproveTool(t.word.clone()),
                                &on_action,
                            )
                            .loading(t.approve_busy)
                            .disabled(t.approve_busy),
                        )
                    })
                    .child(button);
                h_flex()
                    .id(SharedString::from(format!("tool-{}", t.word)))
                    .test_support()
                    .role(Role::Group)
                    .aria_label(SharedString::from(format!("{}: {}", t.name, t.connection)))
                    .gap_3()
                    .px_4()
                    .py_3()
                    .items_start()
                    .rounded(brand::RADIUS_PANEL)
                    .bg(c(pal.surface))
                    .hover(|st| st.bg(c(pal.surface_2)))
                    .child(ProviderAvatar::card(t.word.clone(), !t.found))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .child(
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(c(pal.ink))
                                            .child(t.name.clone()),
                                    )
                                    .child(
                                        h_flex()
                                            .gap(px(5.))
                                            .items_center()
                                            .px(px(6.))
                                            .h(px(20.))
                                            .rounded(brand::RADIUS_CONTROL)
                                            .bg(c(s.wash))
                                            .text_color(c(s.text))
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(div().size(px(6.)).rounded_full().bg(c(s.mark)))
                                            .child(t.connection.clone()),
                                    ),
                            )
                            .when(!t.reports.is_empty(), |el| {
                                el.child(parts::quiet(t.reports.clone(), pal))
                            })
                            .when(!t.file.is_empty(), |el| {
                                el.child(parts::copyable(&t.word, &t.file, pal, &on_action))
                            })
                            .when_some(t.approve_hint.clone(), |el, hint| {
                                el.child(parts::quiet(hint, pal))
                            })
                            .when_some(t.approve_error.clone(), |el, err| {
                                el.child(parts::banner(
                                    &format!("approve-err-{}", t.word),
                                    &err,
                                    Tone::Stop,
                                    pal,
                                ))
                            }),
                    )
                    .child(actions)
            }))
            .into_any_element()
    };

    v_flex()
        .id("tools")
        .size_full()
        .child(
            h_flex()
                .px_5()
                .py_3()
                .gap_3()
                .items_center()
                .border_b_1()
                .border_color(c(pal.line))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(parts::title("Providers", pal))
                        .child(parts::quiet(
                            "Coding providers detected on this computer. You review every hook file before anything changes.",
                            pal,
                        )),
                )
                .child(parts::plain(
                    "look-again",
                    "Look again",
                    Action::LookForTools,
                    &on_action,
                )),
        )
        .child(
            div()
                .id("tools-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(
                    v_flex()
                        .p_5()
                        .gap_3()
                        .children(parts::look_line(&props.look, pal))
                        .when_some(props.empty.as_ref(), |el, e| {
                            el.child(parts::empty(e, Action::LookForTools, pal, &on_action))
                        })
                        .child(rows)
                        .when_some(props.tray_line.clone(), |el, line| {
                            el.child(parts::banner("tray", &line, Tone::Wait, pal))
                        }),
                ),
        )
        .into_any_element()
}
