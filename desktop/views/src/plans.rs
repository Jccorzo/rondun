//! Plans: every plan from every provider in one list, with its steps' progress, the session
//! that works on it, Continue when that session stopped, and Start when no session works on it.

use desktop_model::plans::{PieceProps, PlanButtonProps, PlanRowProps, PlansOrder, PlansProps};
use desktop_model::props::Action;
use desktop_model::style::Tone;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, FontWeight, IntoElement, ParentElement as _, Role, SharedString, Styled as _,
    TestSupportExt as _, Window, div, prelude::*, px,
};

use crate::brand::{self, Palette, color as c};
use crate::hot_bridge::{UiCallback, UiSlots};
use crate::parts;
use crate::widgets::{PlanBar, ProviderAvatar, ProviderIcon, UiIcon};

/// A small word in a tinted box: the session's state, "@Ana", "Only you".
fn tag(text: String, tone: Tone, pal: &Palette) -> AnyElement {
    let s = pal.signal(tone);
    div()
        .flex_none()
        .px(px(6.))
        .py(px(1.))
        .rounded(brand::RADIUS_CONTROL)
        .bg(c(s.wash))
        .text_color(c(s.text))
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .child(text)
        .into_any_element()
}

/// The words of a sentence.
fn words(pieces: &[PieceProps]) -> String {
    pieces.iter().map(|p| p.text.as_str()).collect()
}

/// The one button of a plan: filled for a session that stopped, quiet for all others.
pub(crate) fn button(
    file: &str,
    b: &PlanButtonProps,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let cb = on_action.clone();
    let (action, enabled) = (b.action.clone(), b.enabled);
    let icon = b.agent.clone().map(|agent| {
        if b.primary {
            ProviderIcon::on_ink(agent, 13.)
        } else {
            ProviderIcon::new(agent, 13.)
        }
    });
    h_flex()
        .id(SharedString::from(format!("plan-button-{file}")))
        .test_support()
        .role(Role::Button)
        .aria_label(SharedString::from(b.spoken.clone()))
        .flex_none()
        .h(px(28.))
        .px(px(11.))
        .gap(px(6.))
        .items_center()
        .rounded(brand::RADIUS_CONTROL)
        .text_size(px(12.))
        .when(b.enabled, |el| el.cursor_pointer())
        .when(!b.enabled, |el| el.opacity(0.5))
        .map(|el| {
            if b.primary {
                el.bg(c(pal.ink))
                    .text_color(c(pal.on_ink))
                    .font_weight(FontWeight::SEMIBOLD)
                    .hover(|st| st.opacity(0.88))
            } else {
                el.bg(c(pal.ground))
                    .border_1()
                    .border_color(c(pal.line))
                    .text_color(c(pal.ink))
                    .font_weight(FontWeight::MEDIUM)
                    .hover(|st| st.bg(c(pal.surface_2)))
            }
        })
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            if enabled {
                cb.emit(action.clone(), window, cx);
            }
        })
        .children(icon)
        .child(b.label.clone())
        .into_any_element()
}

/// One plan: who wrote it, its title and where it lives, its steps, and the one next step.
fn row(r: &PlanRowProps, pal: &Palette, on_action: &UiCallback<Action>) -> AnyElement {
    let open_cb = on_action.clone();
    let open = r.open.clone();
    // The tool that wrote it, then each tool it was handed to.
    let mark: AnyElement = match &r.agent {
        Some(first) => ProviderAvatar::new(
            first.clone(),
            34.,
            r.session_style.as_ref().map(|s| s.tone),
            false,
        )
        .into_any_element(),
        None => div()
            .size(px(34.))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .rounded(brand::RADIUS_ROW)
            .bg(c(pal.surface_2))
            .child(UiIcon::muted("docs", 16.))
            .into_any_element(),
    };
    h_flex()
        .id(SharedString::from(format!("plan-{}", r.file)))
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
        .on_click(move |_, window, cx| open_cb.emit(open.clone(), window, cx))
        .child(mark)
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
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(c(pal.ink))
                                .min_w_0()
                                .truncate()
                                .child(r.title.clone()),
                        )
                        .when_some(r.session_style.as_ref(), |el, s| {
                            el.child(tag(s.word.clone(), s.tone, pal))
                        })
                        .when_some(r.provenance.clone(), |el, who| {
                            el.child(tag(who, Tone::Wait, pal))
                        })
                        .when(!r.visibility.is_empty(), |el| {
                            el.child(
                                h_flex()
                                    .flex_none()
                                    .gap(px(3.))
                                    .items_center()
                                    .child(UiIcon::muted("lock", 11.))
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(c(pal.ink_3))
                                            .child(r.visibility.clone()),
                                    ),
                            )
                        }),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .min_w_0()
                        .child(UiIcon::muted("project", 12.))
                        .child(parts::quiet(r.project.clone(), pal).flex_none())
                        // Each tool after the first: the plan was handed over to it.
                        .children(r.handed_to.iter().map(|a| {
                            h_flex()
                                .flex_none()
                                .gap(px(4.))
                                .items_center()
                                .child(UiIcon::muted("arrow-right", 11.))
                                .child(ProviderIcon::muted(a.clone(), 12., true))
                        }))
                        .child(
                            parts::quiet(words(&r.sentence), pal)
                                .min_w_0()
                                .truncate(),
                        ),
                ),
        )
        .child(
            h_flex()
                .flex_none()
                .gap_3()
                .items_center()
                .when_some(r.progress.as_ref(), |el, p| {
                    el.child(PlanBar::new(p.done, p.total, 84., true))
                })
                .child(
                    div()
                        .w(px(112.))
                        .flex_none()
                        .whitespace_nowrap()
                        .text_right()
                        .text_size(brand::TEXT_12)
                        .text_color(c(pal.ink_3))
                        .child(r.when.clone()),
                )
                .child(
                    h_flex()
                        .w(px(98.))
                        .flex_none()
                        .justify_end()
                        .child(match &r.button {
                            Some(b) => button(&r.file, b, pal, on_action),
                            None => UiIcon::muted("chevron-right", 13.).into_any_element(),
                        }),
                ),
        )
        .into_any_element()
}

#[hot_ui::hot_ui]
pub fn render_plans(
    props: &PlansProps,
    pal: &Palette,
    slots: &mut UiSlots,
    on_action: UiCallback<Action>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let order = |label: &'static str, o: PlansOrder| {
        let cb = on_action.clone();
        parts::segment(
            SharedString::from(format!("plans-order-{label}")),
            label,
            props.order == o,
            pal,
        )
        .on_click(move |_, window, cx| cb.emit(Action::SetPlansOrder(o), window, cx))
    };
    let dim = props.look.stale_since.is_some();
    let empty_action = if props.has_projects {
        Action::OpenNewPlan(None, None)
    } else {
        Action::OpenNewProject
    };
    let list: AnyElement = if props.look.loading {
        parts::loading_rows(4, pal)
    } else if props.groups.is_empty() && !props.search.trim().is_empty() {
        parts::no_matches(
            "No plans match your search",
            Action::SetPlansSearch(String::new()),
            pal,
            &on_action,
        )
    } else if let Some(e) = &props.empty {
        let accent = pal.signal(Tone::Ok);
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .pb_12()
            .gap_3()
            .child(
                v_flex()
                    .w(px(76.))
                    .h(px(84.))
                    .px_3()
                    .justify_center()
                    .gap_2()
                    .rounded(brand::RADIUS_PANEL)
                    .bg(c(pal.surface))
                    .border_1()
                    .border_color(c(pal.line_strong))
                    .child(div().w(px(28.)).h(px(4.)).rounded_full().bg(c(pal.ink_3)))
                    .children([32., 24., 30.].into_iter().enumerate().map(|(i, width)| {
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .size(px(10.))
                                    .rounded_full()
                                    .border_1()
                                    .border_color(c(pal.line_strong))
                                    .when(i == 0, |el| {
                                        el.bg(c(accent.mark))
                                            .border_color(c(accent.mark))
                                            .child(UiIcon::on_ink("check", 8.))
                                    }),
                            )
                            .child(
                                div()
                                    .w(px(width))
                                    .h(px(3.))
                                    .rounded_full()
                                    .bg(c(pal.line_strong)),
                            )
                    })),
            )
            .child(parts::title(e.title.clone(), pal).pt_2().text_size(px(19.)))
            .child(
                parts::quiet(e.text.clone(), pal)
                    .text_size(brand::TEXT_13)
                    .line_height(px(20.))
                    .max_w(px(330.))
                    .text_center(),
            )
            .when_some(e.button.clone(), |el, label| {
                el.child(div().pt_1().child(parts::primary(
                    "empty-button",
                    label,
                    empty_action,
                    &on_action,
                )))
            })
            .into_any_element()
    } else {
        v_flex()
            .w_full()
            .pb_4()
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
                            .when_some(g.agent.clone(), |el, a| el.child(ProviderIcon::new(a, 14.)))
                            .child(parts::heading(g.title.clone(), pal))
                            .children(g.count.map(|n| {
                                div()
                                    .text_size(brand::TEXT_12)
                                    .text_color(c(pal.ink_3))
                                    .child(n.to_string())
                            })),
                    )
                    .children(g.rows.iter().map(|r| row(r, pal, &on_action)))
            }))
            .into_any_element()
    };
    v_flex()
        .id("plans")
        .size_full()
        .child(
            h_flex()
                .px_5()
                .py_3()
                .gap_3()
                .items_center()
                .border_b_1()
                .border_color(c(pal.line))
                .flex_wrap()
                .child(parts::title("Plans", pal))
                .when(!props.groups.is_empty() || !props.search.is_empty(), |el| {
                    el.child(
                        parts::quiet(props.header.sentences[0].clone(), pal)
                            .min_w_0()
                            .flex_1()
                            .truncate(),
                    )
                    .child(parts::list_search("plans-search", slots, pal))
                    .when(props.has_projects && !props.read_only, |el| {
                        el.child(parts::plain(
                            "plans-new-plan",
                            "+ New plan",
                            Action::OpenNewPlan(None, None),
                            &on_action,
                        ))
                    })
                    .child(
                        parts::segments(pal)
                            .child(order("By status", PlansOrder::ByStatus))
                            .child(order("By provider", PlansOrder::ByProvider))
                            .child(order("By project", PlansOrder::ByProject)),
                    )
                }),
        )
        .children(parts::look_line(&props.look, pal).map(|l| div().px_5().pt_2().child(l)))
        .child(
            div()
                .id("plans-list")
                .track_scroll(&parts::search_scroll(
                    "plans-search-scroll",
                    &props.search,
                    window,
                    cx,
                ))
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(list),
        )
        .into_any_element()
}
