//! Sessions (Live): what every coding provider is doing right now, icon-first and calm.
//! Rows that need you sit on top with a one-click Continue handover button.

use desktop_model::now::Order;
use desktop_model::props::{Action, NowProps, RowProps};
use desktop_model::style::Tone;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, FontWeight, IntoElement, ParentElement as _, Role, SharedString, Styled as _,
    TestSupportExt as _, Window, div, prelude::*, px,
};

use crate::brand::{self, Palette, color as c};
use crate::hot_bridge::{UiCallback, UiSlots};
use crate::parts;
use crate::widgets::{PlanBar, ProviderAvatar, ProviderIcon, UiIcon};

/// Shared `Live | History` segmented header for Sessions.
pub fn sessions_tabs(
    is_live: bool,
    live_count: u32,
    history_count: u32,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let live_cb = on_action.clone();
    let hist_cb = on_action.clone();
    h_flex()
        .p(px(3.))
        .gap(px(2.))
        .rounded(brand::RADIUS_ROW)
        .bg(c(pal.surface))
        .child(
            Button::new("sessions-tab-live")
                .ghost()
                .xsmall()
                .label(if live_count > 0 {
                    format!("Live ({live_count})")
                } else {
                    "Live".into()
                })
                .selected(is_live)
                .on_click(move |_, window, cx| live_cb.emit(Action::ShowNow, window, cx)),
        )
        .child(
            Button::new("sessions-tab-history")
                .ghost()
                .xsmall()
                .label(if history_count > 0 {
                    format!("History ({history_count})")
                } else {
                    "History".into()
                })
                .selected(!is_live)
                .on_click(move |_, window, cx| hist_cb.emit(Action::ShowHistory, window, cx)),
        )
        .into_any_element()
}

/// One piece of work: icon-first 3-column layout:
/// 1. 30×30 ProviderAvatar with semantic status dot
/// 2. Title (+ exception tag only when stopped/quiet/handed-over) + calm repo / workspace text + single PlanBar
/// 3. Compact time + quick `[TargetIcon] Continue` button when attention is needed (or subtle chevron)
pub fn row(r: &RowProps, pal: &Palette, on_action: &UiCallback<Action>) -> AnyElement {
    match &r.loop_warning {
        None => row_line(r, pal, on_action),
        Some(w) => v_flex()
            .child(row_line(r, pal, on_action))
            .child(div().mx_3().child(loop_warning(w, &r.id, pal, on_action)))
            .into_any_element(),
    }
}

/// "<tool> may be going in circles: …" with Pause and save and Dismiss. Busy until the core
/// answers and the read after shows the move.
/// The pilot's one-time question after a confirmed takeover, with one button per answer.
pub fn grade_question(
    g: &desktop_model::saved::GradeProps,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    h_flex()
        .id(SharedString::from(format!("grade-{}", g.takeover)))
        .test_support()
        .role(Role::Group)
        .aria_label(SharedString::from(g.question.clone()))
        .px_3()
        .py_2()
        .gap_2()
        .items_center()
        .rounded(brand::RADIUS_ROW)
        .bg(c(pal.surface))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(brand::TEXT_12)
                .text_color(c(pal.ink))
                .child(g.question.clone()),
        )
        .children(g.answers.iter().map(|(word, label)| {
            let cb = on_action.clone();
            let action = Action::GradeRestatement(g.takeover.clone(), word.clone());
            Button::new(SharedString::from(format!("grade-{word}")))
                .xsmall()
                .label(label.clone())
                .disabled(g.busy)
                .on_click(move |_, window, cx| cb.emit(action.clone(), window, cx))
        }))
        .when_some(g.error.clone(), |el, e| {
            el.child(
                div()
                    .text_size(brand::TEXT_12)
                    .text_color(c(pal.signal(Tone::Stop).text))
                    .child(e),
            )
        })
        .into_any_element()
}

pub fn loop_warning(
    w: &desktop_model::saved::LoopWarningProps,
    session: &str,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let warn = pal.signal(Tone::Warn);
    let pause_cb = on_action.clone();
    let dismiss_cb = on_action.clone();
    let (pause_id, dismiss_id) = (session.to_owned(), session.to_owned());
    v_flex()
        .id(SharedString::from(format!("loop-{session}")))
        .test_support()
        .role(Role::Status)
        .aria_label(SharedString::from(w.line.clone()))
        .px_3()
        .py_2()
        .gap_1()
        .rounded(brand::RADIUS_ROW)
        .bg(c(warn.wash))
        .child(
            h_flex()
                .gap_3()
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(brand::TEXT_12)
                        .text_color(c(warn.text))
                        .child(w.line.clone()),
                )
                .child(
                    Button::new(SharedString::from(format!("loop-pause-{session}")))
                        .xsmall()
                        .label(if w.busy {
                            "Pausing…"
                        } else {
                            "Pause and save"
                        })
                        .disabled(w.busy)
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            pause_cb.emit(Action::PauseAndSave(pause_id.clone()), window, cx)
                        }),
                )
                .child(
                    Button::new(SharedString::from(format!("loop-dismiss-{session}")))
                        .ghost()
                        .xsmall()
                        .label("Dismiss")
                        .disabled(w.busy)
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            dismiss_cb.emit(Action::DismissLoop(dismiss_id.clone()), window, cx)
                        }),
                ),
        )
        .when_some(w.error.clone(), |el, e| el.child(parts::quiet(e, pal)))
        .into_any_element()
}

fn row_line(r: &RowProps, pal: &Palette, on_action: &UiCallback<Action>) -> AnyElement {
    let cb = on_action.clone();
    let id = r.id.clone();
    let show_state_tag = matches!(r.style.tone, Tone::Stop | Tone::Warn)
        || r.style.mark == desktop_model::style::Mark::Joint;
    let s = pal.signal(r.style.tone);
    let repo_crumb = if r.project == r.repo_name || r.repo_name.is_empty() {
        r.project.clone()
    } else {
        format!("{} / {}", r.project, r.repo_name)
    };
    let meta = match &r.workspace_line {
        Some(ws) => format!("{repo_crumb} · {ws}"),
        None => repo_crumb,
    };
    let handover_cb = on_action.clone();
    let handover_id = r.id.clone();
    h_flex()
        .id(SharedString::from(format!("row-{}", r.id)))
        .test_support()
        .role(Role::Button)
        .aria_label(SharedString::from(r.spoken.clone()))
        .min_h(px(56.))
        .mx_3()
        .px_3()
        .py_2()
        .gap_3()
        .items_center()
        .rounded(brand::RADIUS_PANEL)
        .cursor_pointer()
        .hover(|st| st.bg(c(pal.surface)))
        .on_click(move |_, window, cx| cb.emit(Action::OpenWork(id.clone()), window, cx))
        // Column 1: Provider icon avatar + status dot
        .child(ProviderAvatar::new(
            r.agent_word.clone(),
            34.,
            Some(r.style.tone),
            r.lane.pulse,
        ))
        // Column 2: Title + quiet workspace metadata + single compact PlanBar
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(3.))
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .min_w_0()
                        .child(
                            div()
                                .font_weight(if r.is_fallback_title {
                                    FontWeight::NORMAL
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .text_color(c(if r.is_fallback_title {
                                    pal.ink_2
                                } else {
                                    pal.ink
                                }))
                                .min_w_0()
                                .truncate()
                                .child(r.title.clone()),
                        )
                        .when(show_state_tag, |el| {
                            el.child(
                                div()
                                    .flex_none()
                                    .px(px(6.))
                                    .py(px(1.))
                                    .rounded(brand::RADIUS_CONTROL)
                                    .bg(c(s.wash))
                                    .text_color(c(s.text))
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(r.style.word.clone()),
                            )
                        })
                        .when_some(r.provenance.clone(), |el, prov| {
                            let wait = pal.signal(Tone::Wait);
                            el.child(
                                div()
                                    .flex_none()
                                    .px(px(6.))
                                    .py(px(1.))
                                    .rounded(brand::RADIUS_CONTROL)
                                    .bg(c(wait.wash))
                                    .text_color(c(wait.text))
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(prov),
                            )
                        }),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .min_w_0()
                        .child(UiIcon::muted("repo", 12.))
                        .child(parts::quiet(meta, pal).min_w_0().truncate())
                        .when_some(r.plan.as_ref(), |el, p| {
                            el.child(PlanBar::new(p.done, p.total, 52., true))
                        }),
                ),
        )
        // Column 3: Short time + quick Continue button (on Needs Attention) or subtle chevron
        .child(
            h_flex()
                .flex_none()
                .gap_3()
                .items_center()
                .child(
                    div()
                        .text_size(brand::TEXT_12)
                        .text_color(c(pal.ink_3))
                        .child(r.short_time.clone()),
                )
                .child(if r.can_continue {
                    let quick_target = r.suggested_target.clone();
                    let direct = r.direct_continue;
                    h_flex()
                        .id(SharedString::from(format!("quick-continue-{}", r.id)))
                        .h(px(28.))
                        .px(px(11.))
                        .gap(px(6.))
                        .items_center()
                        .rounded(brand::RADIUS_CONTROL)
                        .bg(c(pal.ink))
                        .text_color(c(pal.on_ink))
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .cursor_pointer()
                        .hover(|st| st.opacity(0.88))
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            let action = if direct && quick_target.is_some() {
                                Action::QuickContinue {
                                    session: handover_id.clone(),
                                    tool: quick_target.clone(),
                                }
                            } else {
                                Action::OpenWorkHandover(handover_id.clone())
                            };
                            handover_cb.emit(action, window, cx);
                        })
                        .when_some(r.suggested_target.as_ref(), |el, target| {
                            el.child(ProviderIcon::on_ink(target.clone(), 13.))
                        })
                        .child("Continue")
                        .into_any_element()
                } else {
                    UiIcon::muted("chevron-right", 13.).into_any_element()
                }),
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
    let empty_action = props
        .empty
        .as_ref()
        .and_then(|e| e.button.as_deref())
        .map_or(Action::ShowTools, |lbl| {
            if lbl.contains("repo") {
                Action::OpenAddRepo
            } else {
                Action::ShowTools
            }
        });
    let list: AnyElement = if props.look.loading {
        parts::loading_rows(4, pal)
    } else if let Some(e) = &props.empty {
        parts::empty(e, empty_action, pal, &on_action)
    } else {
        v_flex()
            .w_full()
            .when(dim, |el| el.opacity(0.6))
            .children(props.groups.iter().map(|g| {
                v_flex()
                    .w_full()
                    .child(
                        h_flex()
                            .px_5()
                            .pt_4()
                            .pb_1()
                            .gap_2()
                            .items_center()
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
        // Screen header with Live | History segmented switch and order controls
        .child(
            h_flex()
                .px_5()
                .py_3()
                .gap_3()
                .items_center()
                .border_b_1()
                .border_color(c(pal.line))
                .child(parts::title("Sessions", pal))
                .child(sessions_tabs(
                    true,
                    props.live_count,
                    props.history_count,
                    pal,
                    &on_action,
                ))
                .child(div().flex_1())
                .child(parts::plain(
                    "sessions-new-plan",
                    "+ New plan",
                    Action::OpenNewPlan(None, None),
                    &on_action,
                ))
                .child(
                    h_flex()
                        .p(px(3.))
                        .gap(px(2.))
                        .rounded(brand::RADIUS_ROW)
                        .bg(c(pal.surface))
                        .child(order("Needs you first", Order::NeedsYouFirst))
                        .child(order("By project", Order::ByProject))
                        .when(props.has_teammates, |el| {
                            el.child(order("By person", Order::ByPerson))
                        }),
                ),
        )
        .when_some(props.files_need.clone(), |el, text| {
            el.child(
                h_flex()
                    .px_5()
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
                        "Open Projects",
                        Action::ShowFiles,
                        &on_action,
                    )),
            )
        })
        .when_some(props.grade.as_ref(), |el, g| {
            el.child(div().px_5().pt_3().child(grade_question(g, pal, &on_action)))
        })
        .children(parts::look_line(&props.look, pal).map(|l| div().px_5().pt_2().child(l)))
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
