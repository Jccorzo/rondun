//! Tools: what is on this computer, what each tool can report, and connect or disconnect. The
//! four tools are shown the same way, in alphabetical order.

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
            .gap_2()
            .children(props.rows.iter().map(|t| {
                let s = pal.signal(t.tone);
                let button: AnyElement = if !t.in_version {
                    parts::quiet("Not in this version", pal).into_any_element()
                } else if t.can_connect {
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
                v_flex()
                    .id(SharedString::from(format!("tool-{}", t.word)))
                    .test_support()
                    .role(Role::Group)
                    .aria_label(SharedString::from(format!("{}: {}", t.name, t.connection)))
                    .gap_1()
                    .px_4()
                    .py_3()
                    .rounded(brand::RADIUS_PANEL)
                    .border_1()
                    .border_color(c(pal.line))
                    .child(
                        h_flex()
                            .gap_3()
                            .items_center()
                            .child(
                                div()
                                    .w(px(130.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(t.name.clone()),
                            )
                            .child(
                                h_flex()
                                    .gap(px(6.))
                                    .items_center()
                                    .px(px(6.))
                                    .h(px(22.))
                                    .rounded(brand::RADIUS_CONTROL)
                                    .bg(c(s.wash))
                                    .text_color(c(s.text))
                                    .text_size(brand::TEXT_12)
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(div().size(px(7.)).rounded_full().bg(c(s.mark)))
                                    .child(t.connection.clone()),
                            )
                            .child(div().flex_1())
                            .child(button),
                    )
                    .when(!t.reports.is_empty(), |el| {
                        el.child(parts::quiet(t.reports.clone(), pal))
                    })
                    .when(!t.file.is_empty(), |el| {
                        el.child(parts::copyable(&t.word, &t.file, pal, &on_action))
                    })
            }))
            .into_any_element()
    };
    div()
        .id("tools")
        .size_full()
        .overflow_y_scroll()
        .child(
            v_flex()
                .p_4()
                .gap_3()
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .child(
                            v_flex()
                                .flex_1()
                                .gap_1()
                                .child(parts::title("Tools", pal))
                                .child(parts::quiet(
                                    "What is on this computer, what each tool reports, and which file connecting changes. Nothing is read or written before you review it.",
                                    pal,
                                )),
                        )
                        .child(parts::plain("look-again", "Look again", Action::LookForTools, &on_action)),
                )
                .children(parts::look_line(&props.look, pal))
                .when_some(props.empty.as_ref(), |el, e| {
                    el.child(parts::empty(e, Action::LookForTools, pal, &on_action))
                })
                .child(rows)
                .when_some(props.tray_line.clone(), |el, line| {
                    el.child(parts::banner("tray", &line, Tone::Wait, pal))
                })
                .child(
                    v_flex()
                        .pt_2()
                        .gap_1()
                        .child(parts::heading("On this computer", pal))
                        .child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .child(parts::body(props.login.line.clone(), pal))
                                .when_some(props.login.button.clone(), |el, label| {
                                    el.child(parts::plain(
                                        "start-at-login",
                                        label,
                                        Action::SetStartAtLogin(props.login.turn_on),
                                        &on_action,
                                    ))
                                }),
                        )
                        .when_some(props.login.failed.clone(), |el, why| {
                            el.child(parts::banner("start-at-login-failed", &why, Tone::Stop, pal))
                        })
                        .child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .child(parts::body(props.update.line.clone(), pal))
                                .when_some(props.update.button.clone(), |el, label| {
                                    el.child(if props.update.update_now {
                                        parts::primary("update", label, Action::Update, &on_action)
                                    } else {
                                        parts::plain("update", label, Action::CheckForUpdates, &on_action)
                                    })
                                }),
                        )
                        .when_some(props.update.failed.clone(), |el, why| {
                            el.child(parts::banner("update-failed", &why, Tone::Stop, pal))
                        })
                        .when_some(props.update.note.clone(), |el, why| {
                            el.child(parts::quiet(why, pal))
                        })
                        .children(props.settings.iter().map(|s| parts::body(s.clone(), pal))),
                ),
        )
        .into_any_element()
}
