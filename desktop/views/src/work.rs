//! Session Detail: compact header + timeline lane + reading tabs (`Plan` | `Project files`)
//! paired with a promoted `Continue →` action button in the top bar.

use desktop_model::props::{
    Action, ContinuePhase, ContinueProps, SessionPlanProps, SessionWorkspaceProps, WorkProps,
};
use desktop_model::style::Tone;
use desktop_model::work::WorkTab;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, FontWeight, IntoElement, ParentElement as _, Role, SharedString, Styled as _,
    TestSupportExt as _, Window, div, prelude::*, px,
};

use crate::brand::{self, Palette, color as c};
use crate::hot_bridge::{UiCallback, UiSlots};
use crate::parts;
use crate::widgets::{Lane, PlanBar, ProviderAvatar, ProviderIcon, StateChip, UiIcon};

fn plan_tab(
    plan: &SessionPlanProps,
    facts: &[(String, String)],
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let body: AnyElement = if plan.loading {
        parts::loading_rows(3, pal)
    } else if plan.steps.is_empty() && plan.file_path.is_none() {
        v_flex()
            .py_6()
            .items_center()
            .gap_2()
            .child(parts::body("No saved plan for this session yet.", pal))
            .child(parts::quiet(
                "When the provider writes or approves a plan, each step and its progress tracks here.",
                pal,
            ))
            .child(div().pt_1().child(parts::primary(
                "work-start-plan",
                "+ Start a plan",
                Action::OpenNewPlan(plan.project_id.clone(), plan.suggested_title.clone()),
                on_action,
            )))
            .into_any_element()
    } else {
        v_flex()
            .gap_3()
            // Compact plan summary toolbar
            .child(
                h_flex()
                    .px_3()
                    .py_2()
                    .gap_3()
                    .items_center()
                    .rounded(brand::RADIUS_PANEL)
                    .bg(c(pal.surface))
                    .child(PlanBar::new(plan.done, plan.total, 72., false))
                    .child(
                        div()
                            .text_size(brand::TEXT_12)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(c(pal.ink))
                            .child(if plan.total > 0 {
                                format!("{}/{} done · {} left", plan.done, plan.total, plan.left)
                            } else {
                                "Saved plan".into()
                            }),
                    )
                    .when(plan.approved == Some(true), |el| {
                        let ok = pal.signal(Tone::Ok);
                        el.child(
                            div()
                                .px(px(6.))
                                .py(px(1.))
                                .rounded(brand::RADIUS_CONTROL)
                                .bg(c(ok.wash))
                                .text_color(c(ok.text))
                                .text_size(px(11.))
                                .child("Approved"),
                        )
                    })
                    .child(div().flex_1())
                    .when_some(plan.file_path.clone(), |el, path| {
                        el.child(parts::mono(path, pal).truncate())
                    })
                    .when_some(plan.full_path.clone(), |el, full| {
                        el.child(parts::plain(
                            "open-plan",
                            "Open",
                            Action::OpenPath(full),
                            on_action,
                        ))
                    }),
            )
            // Structured steps checklist (zero noisy "Left" pills)
            .when(!plan.steps.is_empty(), |el| {
                el.child(
                    v_flex()
                        .rounded(brand::RADIUS_PANEL)
                        .bg(c(pal.surface))
                        .overflow_hidden()
                        .children(plan.steps.iter().enumerate().map(|(i, s)| {
                            let is_done = s.status == "done";
                            let is_doing = s.status == "in_progress";
                            let is_dropped = s.status == "dropped";
                            let ok = pal.signal(Tone::Ok);
                            let wait = pal.signal(Tone::Wait);
                            h_flex()
                                .id(("plan-step", i))
                                .px_3()
                                .py_2()
                                .gap_3()
                                .items_center()
                                .when(i > 0, |r| r.border_t_1().border_color(c(pal.line)))
                                .when(is_doing, |r| r.bg(c(pal.surface_2)))
                                .child(if is_done {
                                    div()
                                        .size(px(16.))
                                        .flex_none()
                                        .rounded_full()
                                        .bg(c(ok.wash))
                                        .text_color(c(ok.text))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_size(px(11.))
                                        .font_weight(FontWeight::BOLD)
                                        .child("✓")
                                } else if is_doing {
                                    div()
                                        .size(px(16.))
                                        .flex_none()
                                        .rounded_full()
                                        .bg(c(wait.wash))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(div().size(px(7.)).rounded_full().bg(c(wait.mark)))
                                } else {
                                    div()
                                        .size(px(16.))
                                        .flex_none()
                                        .rounded_full()
                                        .border_1()
                                        .border_color(c(pal.line_strong))
                                })
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(brand::TEXT_13)
                                        .text_color(c(if is_done || is_dropped {
                                            pal.ink_3
                                        } else {
                                            pal.ink
                                        }))
                                        .when(is_doing, |t| t.font_weight(FontWeight::MEDIUM))
                                        .child(s.text.clone()),
                                )
                                .when(is_doing, |r| {
                                    r.child(
                                        div()
                                            .px(px(6.))
                                            .py(px(1.))
                                            .rounded(brand::RADIUS_CONTROL)
                                            .bg(c(wait.wash))
                                            .text_color(c(wait.text))
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .child("Doing"),
                                    )
                                })
                        })),
                )
            })
            .into_any_element()
    };

    v_flex()
        .gap_4()
        .child(body)
        .when(!facts.is_empty(), |el| {
            el.child(
                v_flex()
                    .pt_3()
                    .border_t_1()
                    .border_color(c(pal.line))
                    .gap_1()
                    .child(parts::heading("Session details", pal))
                    .children(facts.iter().map(|(label, value)| {
                        h_flex()
                            .gap_3()
                            .items_start()
                            .child(
                                div()
                                    .w(px(96.))
                                    .flex_none()
                                    .text_size(brand::TEXT_12)
                                    .text_color(c(pal.ink_3))
                                    .child(label.clone()),
                            )
                            .child(
                                parts::body(value.clone(), pal)
                                    .flex_1()
                                    .min_w_0()
                                    .truncate(),
                            )
                    })),
            )
        })
        .into_any_element()
}

fn workspace_tab(
    ws: &SessionWorkspaceProps,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    if ws.loading {
        return parts::loading_rows(3, pal);
    }
    if ws.workspaces.is_empty() && ws.activity.is_empty() {
        return v_flex()
            .py_6()
            .items_center()
            .gap_1()
            .child(parts::body("No project workspace access recorded yet.", pal))
            .child(parts::quiet(
                "When this session reads or writes project files, those workspaces and files appear here.",
                pal,
            ))
            .into_any_element();
    }
    v_flex()
        .gap_4()
        .when(!ws.workspaces.is_empty(), |el| {
            el.child(
                v_flex()
                    .gap_2()
                    .child(parts::heading("Workspace permissions", pal))
                    .children(ws.workspaces.iter().enumerate().map(|(i, w)| {
                        let cb = on_action.clone();
                        let pid = w.project_id.clone();
                        let verb = if w.access == "write" {
                            "Writes to"
                        } else {
                            "Reads from"
                        };
                        h_flex()
                            .id(("ws-perm", i))
                            .px_3()
                            .py_2()
                            .gap_3()
                            .items_center()
                            .rounded(brand::RADIUS_PANEL)
                            .bg(c(pal.surface))
                            .cursor_pointer()
                            .hover(|st| st.bg(c(pal.surface_2)))
                            .on_click(move |_, window, cx| {
                                cb.emit(Action::OpenProject(pid.clone()), window, cx)
                            })
                            .child(UiIcon::muted("folder", 14.))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        h_flex()
                                            .gap_1()
                                            .items_center()
                                            .child(parts::quiet(verb, pal))
                                            .child(
                                                div()
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(c(pal.ink))
                                                    .child(w.project_name.clone()),
                                            ),
                                    )
                                    .child(parts::quiet(w.via.clone(), pal).truncate()),
                            )
                            .child(parts::quiet("Open project ›", pal))
                    })),
            )
        })
        .when(!ws.activity.is_empty(), |el| {
            el.child(
                v_flex()
                    .gap_2()
                    .child(parts::heading("Files touched by this session", pal))
                    .child(
                        v_flex()
                            .rounded(brand::RADIUS_PANEL)
                            .bg(c(pal.surface))
                            .children(ws.activity.iter().enumerate().map(|(i, a)| {
                                let verb = if a.access == "write" { "Wrote" } else { "Read" };
                                h_flex()
                                    .id(("ws-touch", i))
                                    .px_3()
                                    .py_2()
                                    .gap_3()
                                    .items_center()
                                    .when(i > 0, |r| r.border_t_1().border_color(c(pal.line)))
                                    .child(
                                        div()
                                            .w(px(42.))
                                            .flex_none()
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(c(pal.ink_2))
                                            .child(verb),
                                    )
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .child(parts::mono(a.path.clone(), pal).truncate())
                                            .child(parts::quiet(
                                                format!("{} · {}", a.project_name, a.source),
                                                pal,
                                            )),
                                    )
                                    .child(parts::quiet(a.when.clone(), pal))
                            })),
                    ),
            )
        })
        .into_any_element()
}

fn stop_hero_card(props: &WorkProps, pal: &Palette, on_action: &UiCallback<Action>) -> AnyElement {
    let stop = pal.signal(Tone::Stop);
    let headline = props
        .stop_headline
        .clone()
        .unwrap_or_else(|| "This session stopped".into());
    let choose_cb = on_action.clone();
    let cta: AnyElement = if let Some((word, name)) = props.suggested_tool.clone() {
        let cb = on_action.clone();
        let sid = props.session_id.clone();
        let icon_word = word.clone();
        let label = format!("Continue in {name}");
        h_flex()
            .gap_2()
            .items_center()
            .flex_none()
            .child(
                h_flex()
                    .id("hero-quick-continue")
                    .test_support()
                    .role(Role::Button)
                    .aria_label(SharedString::from(label.clone()))
                    .h(px(36.))
                    .px(px(14.))
                    .gap(px(8.))
                    .items_center()
                    .rounded(brand::RADIUS_ROW)
                    .bg(c(pal.ink))
                    .text_color(c(pal.on_ink))
                    .text_size(brand::TEXT_13)
                    .font_weight(FontWeight::SEMIBOLD)
                    .cursor_pointer()
                    .hover(|st| st.opacity(0.9))
                    .on_click(move |_, window, cx| {
                        cb.emit(
                            Action::QuickContinue {
                                session: sid.clone(),
                                tool: Some(word.clone()),
                            },
                            window,
                            cx,
                        )
                    })
                    .child(ProviderIcon::on_ink(icon_word, 15.))
                    .child(label)
                    .child("→"),
            )
            .child(
                Button::new("hero-choose-provider")
                    .ghost()
                    .small()
                    .label("Choose provider")
                    .on_click(move |_, window, cx| {
                        choose_cb.emit(Action::OpenContinue, window, cx)
                    }),
            )
            .into_any_element()
    } else {
        let cb = on_action.clone();
        h_flex()
            .id("hero-open-handover")
            .test_support()
            .role(Role::Button)
            .aria_label("Continue in another provider")
            .h(px(36.))
            .px(px(14.))
            .gap(px(6.))
            .items_center()
            .rounded(brand::RADIUS_ROW)
            .bg(c(pal.ink))
            .text_color(c(pal.on_ink))
            .text_size(brand::TEXT_13)
            .font_weight(FontWeight::SEMIBOLD)
            .cursor_pointer()
            .hover(|st| st.opacity(0.9))
            .on_click(move |_, window, cx| cb.emit(Action::OpenContinue, window, cx))
            .child("Continue in another provider →")
            .into_any_element()
    };
    h_flex()
        .id("work-stop-hero")
        .test_support()
        .role(Role::Region)
        .aria_label(SharedString::from(headline.clone()))
        .w_full()
        .px_4()
        .py_3()
        .gap_4()
        .items_center()
        .rounded(brand::RADIUS_PANEL)
        .bg(c(stop.wash))
        .border_1()
        .border_color(brand::stop_rim(pal))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(3.))
                .child(
                    div()
                        .text_size(brand::TEXT_15)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c(pal.ink))
                        .child(headline),
                )
                .child(
                    div()
                        .text_size(brand::TEXT_12)
                        .text_color(c(pal.ink_2))
                        .child(
                            "Pick up right where it left off with your files and plan preserved.",
                        ),
                ),
        )
        .child(cta)
        .into_any_element()
}

fn provider_card(
    i: usize,
    t: &desktop_model::props::ToolChoiceProps,
    interactive: bool,
    fence_failed: bool,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let cb = on_action.clone();
    let word = t.word.clone();
    let enabled = t.enabled && interactive;
    let stop = pal.signal(Tone::Stop);
    let (subtitle, sub_color) = if fence_failed && t.selected {
        ("Fence check failed".to_owned(), stop.text)
    } else if !t.reason.is_empty() {
        (t.reason.clone(), pal.ink_3)
    } else {
        ("Connected · ready".to_owned(), pal.ink_2)
    };
    h_flex()
        .id(("tool-choice", i))
        .test_support()
        .role(Role::RadioButton)
        .aria_label(SharedString::from(t.name.clone()))
        .flex_1()
        .min_w_0()
        .p_3()
        .gap_3()
        .items_center()
        .rounded(brand::RADIUS_PANEL)
        .border_1()
        .border_color(c(if t.selected { pal.ink } else { pal.line }))
        .bg(c(if t.selected {
            pal.surface_2
        } else {
            pal.ground
        }))
        .when(enabled, |el| {
            el.cursor_pointer()
                .hover(|s| s.bg(c(pal.surface_2)))
                .on_click(move |_, window, cx| cb.emit(Action::PickTool(word.clone()), window, cx))
        })
        .child(
            div()
                .size(px(32.))
                .flex_none()
                .rounded(brand::RADIUS_ROW)
                .bg(brand::avatar_well(pal.dark))
                .flex()
                .items_center()
                .justify_center()
                .child(ProviderIcon::muted(t.word.clone(), 18., !t.enabled)),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(
                    div()
                        .text_size(brand::TEXT_13)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c(if t.enabled { pal.ink } else { pal.ink_3 }))
                        .truncate()
                        .child(t.name.clone()),
                )
                .child(
                    div()
                        .text_size(brand::TEXT_12)
                        .text_color(c(sub_color))
                        .truncate()
                        .child(subtitle),
                ),
        )
        .child(
            div()
                .size(px(16.))
                .flex_none()
                .rounded_full()
                .border_1()
                .border_color(c(if t.selected {
                    pal.ink
                } else if t.enabled {
                    pal.line_strong
                } else {
                    pal.line
                }))
                .when(t.selected, |el| el.bg(c(pal.ink)))
                .flex()
                .items_center()
                .justify_center()
                .when(t.selected, |el| {
                    el.child(div().size(px(6.)).rounded_full().bg(c(pal.on_ink)))
                }),
        )
        .into_any_element()
}

fn continue_panel(
    p: &ContinueProps,
    read_only: bool,
    pal: &Palette,
    slots: &mut UiSlots,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let panel = v_flex()
        .id("continue")
        .test_support()
        .role(Role::Region)
        .aria_label("Continue")
        .gap_4()
        .p_4()
        .rounded(brand::RADIUS_PANEL)
        .bg(c(pal.surface));
    if p.phase == ContinuePhase::Closed {
        return if p.allowed && !read_only {
            let cb = on_action.clone();
            panel
                .child(
                    v_flex()
                        .gap_1()
                        .child(parts::title("Continue in another provider", pal))
                        .child(parts::quiet(
                            "Pick up right where it left off with your files, plan, and latest checkpoint.",
                            pal,
                        )),
                )
                .child(
                    h_flex().child(
                        h_flex()
                            .id("open-continue")
                            .test_support()
                            .role(Role::Button)
                            .aria_label("Continue in another provider")
                            .h(px(36.))
                            .px(px(16.))
                            .gap(px(8.))
                            .items_center()
                            .rounded(brand::RADIUS_ROW)
                            .bg(c(pal.ink))
                            .text_color(c(pal.on_ink))
                            .text_size(brand::TEXT_13)
                            .font_weight(FontWeight::SEMIBOLD)
                            .cursor_pointer()
                            .hover(|st| st.opacity(0.9))
                            .on_click(move |_, window, cx| {
                                cb.emit(Action::OpenContinue, window, cx)
                            })
                            .child("Choose provider & continue →"),
                    ),
                )
                .into_any_element()
        } else {
            panel
                .child(parts::title("Continue in another provider", pal))
                .child(parts::quiet(
                    if read_only {
                        "rondun on this computer is not answering, so nothing can move now."
                            .to_owned()
                    } else {
                        p.refused.clone()
                    },
                    pal,
                ))
                .into_any_element()
        };
    }

    let can_pick = matches!(
        p.phase,
        ContinuePhase::Picking | ContinuePhase::Failed | ContinuePhase::Cancelled
    );
    let any_picked = p.tools.iter().any(|t| t.selected && t.enabled);
    let pair_rows =
        v_flex()
            .gap_2()
            .children(p.tools.chunks(2).enumerate().map(|(row_idx, chunk)| {
                let base = row_idx * 2;
                let row = h_flex().gap_2().w_full().child(provider_card(
                    base,
                    &chunk[0],
                    can_pick,
                    p.fence_refused,
                    pal,
                    on_action,
                ));
                if let Some(second) = chunk.get(1) {
                    row.child(provider_card(
                        base + 1,
                        second,
                        can_pick,
                        p.fence_refused,
                        pal,
                        on_action,
                    ))
                } else {
                    row.child(div().flex_1())
                }
            }));

    let moves = v_flex()
        .pt_3()
        .border_t_1()
        .border_color(c(pal.line))
        .child(
            h_flex()
                .gap_6()
                .items_start()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_2()
                        .child(parts::heading("The new provider gets", pal))
                        .child(parts::list(&p.gets, "+", pal)),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_2()
                        .child(parts::heading("It does not get", pal))
                        .child(parts::list(&p.not_gets, "–", pal)),
                ),
        );

    let tone = match p.phase {
        ContinuePhase::Continued => Some(Tone::Ok),
        ContinuePhase::Failed => Some(Tone::Stop),
        ContinuePhase::Cancelled => Some(Tone::Off),
        ContinuePhase::Waiting
        | ContinuePhase::Offering
        | ContinuePhase::Launching
        | ContinuePhase::Cancelling => Some(Tone::Wait),
        ContinuePhase::Picking | ContinuePhase::Closed => None,
    };

    let cancel_cb = on_action.clone();
    let start_cb = on_action.clone();
    let terminal_cb = on_action.clone();
    let back_cb = on_action.clone();
    let is_busy = matches!(
        p.phase,
        ContinuePhase::Offering | ContinuePhase::Launching | ContinuePhase::Cancelling
    );
    let primary_cta_label = if p.picked_name.is_empty() {
        "Select a provider".to_owned()
    } else if p.phase == ContinuePhase::Failed {
        format!("Try again in {}", p.picked_name)
    } else {
        format!("Continue in {}", p.picked_name)
    };
    let can_start = any_picked && !read_only && p.allowed;

    let buttons = h_flex()
        .gap_3()
        .items_center()
        .when(can_pick, |el| {
            let icon_word = p.picked_word.clone();
            let label = primary_cta_label.clone();
            el.child(
                h_flex()
                    .id("start-continue")
                    .test_support()
                    .role(Role::Button)
                    .aria_label(SharedString::from(label.clone()))
                    .h(px(38.))
                    .px(px(16.))
                    .gap(px(8.))
                    .items_center()
                    .rounded(brand::RADIUS_ROW)
                    .bg(c(if can_start { pal.ink } else { pal.surface_2 }))
                    .text_color(c(if can_start { pal.on_ink } else { pal.ink_3 }))
                    .text_size(brand::TEXT_13)
                    .font_weight(FontWeight::SEMIBOLD)
                    .when(can_start, |b| {
                        b.cursor_pointer().hover(|st| st.opacity(0.9)).on_click(
                            move |_, window, cx| {
                                start_cb.emit(Action::StartLocalContinue, window, cx)
                            },
                        )
                    })
                    .when(can_start && !icon_word.is_empty(), |b| {
                        b.child(ProviderIcon::on_ink(icon_word, 15.))
                    })
                    .child(label)
                    .when(can_start, |b| b.child("→")),
            )
        })
        .when(
            matches!(p.phase, ContinuePhase::Waiting) && !p.command.is_empty(),
            |el| {
                let icon_word = p.picked_word.clone();
                let label = p.terminal_button.clone();
                el.child(
                    h_flex()
                        .id("open-terminal")
                        .test_support()
                        .role(Role::Button)
                        .aria_label(SharedString::from(label.clone()))
                        .h(px(36.))
                        .px(px(14.))
                        .gap(px(8.))
                        .items_center()
                        .rounded(brand::RADIUS_ROW)
                        .bg(c(pal.ink))
                        .text_color(c(pal.on_ink))
                        .text_size(brand::TEXT_13)
                        .font_weight(FontWeight::SEMIBOLD)
                        .cursor_pointer()
                        .hover(|st| st.opacity(0.9))
                        .on_click(move |_, window, cx| {
                            terminal_cb.emit(Action::OpenTerminal, window, cx)
                        })
                        .when(!icon_word.is_empty(), |b| {
                            b.child(ProviderIcon::on_ink(icon_word, 14.))
                        })
                        .child(label),
                )
            },
        )
        .when(matches!(p.phase, ContinuePhase::Waiting), |el| {
            el.when_some(p.worktree_folder.clone(), |el, folder| {
                el.child(parts::plain(
                    "open-worktree",
                    "Open folder",
                    Action::OpenPath(folder),
                    on_action,
                ))
            })
        })
        .when(is_busy, |el| {
            let busy_text = if p.busy_label.is_empty() {
                "Please wait…".to_owned()
            } else {
                p.busy_label.clone()
            };
            el.child(
                Button::new("continue-busy")
                    .outline()
                    .small()
                    .label(busy_text)
                    .loading(true)
                    .disabled(true),
            )
        })
        .when(p.phase == ContinuePhase::Continued, |el| {
            el.child(
                Button::new("continue-done-back")
                    .outline()
                    .small()
                    .label("Back to Sessions")
                    .on_click(move |_, window, cx| back_cb.emit(Action::Back, window, cx)),
            )
        })
        .when(
            matches!(p.phase, ContinuePhase::Picking | ContinuePhase::Waiting),
            |el| {
                el.child(
                    Button::new("cancel-continue")
                        .ghost()
                        .small()
                        .label(if p.phase == ContinuePhase::Picking {
                            "Cancel"
                        } else {
                            "Cancel continue"
                        })
                        .on_click(move |_, window, cx| {
                            cancel_cb.emit(Action::CancelContinue, window, cx)
                        }),
                )
            },
        );

    let command = (!p.command.is_empty()).then(|| {
        v_flex()
            .gap_1()
            .child(parts::quiet(
                "Launch command (or run in your terminal):",
                pal,
            ))
            .child(parts::copyable(
                "continue-command",
                &p.command,
                pal,
                on_action,
            ))
    });
    let fallback = (p.fence_refused && !p.fallback_command.is_empty()).then(|| {
        v_flex()
            .gap_1()
            .child(parts::quiet("Start manually:", pal))
            .child(parts::copyable(
                "continue-fallback",
                &p.fallback_command,
                pal,
                on_action,
            ))
    });
    let message = tone
        .filter(|_| !p.message.is_empty())
        .map(|tone| parts::banner("continue-message", &p.message, tone, pal));

    panel
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .gap_3()
                .child(parts::title("Continue in another provider", pal))
                .child(parts::quiet(
                    "Instant handoff · plan & checkpoint preserved",
                    pal,
                )),
        )
        .children(message)
        .when(can_pick, |el| el.child(pair_rows))
        .when_some(p.options.as_ref().filter(|_| can_pick), |el, o| {
            let field = slots.try_take(&format!("launch-model-{}", o.tool));
            el.child(parts::launch_options(
                "continue", o, false, field, pal, on_action,
            ))
        })
        .child(buttons)
        .children(command)
        .children(fallback)
        .child(moves)
        .into_any_element()
}

#[hot_ui::hot_ui]
pub fn render_work(
    props: &WorkProps,
    pal: &Palette,
    slots: &mut UiSlots,
    on_action: UiCallback<Action>,
    _window: &mut Window,
    _cx: &mut App,
) -> AnyElement {
    let head: AnyElement = match &props.row {
        Some(r) => v_flex()
            .gap_3()
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(ProviderAvatar::new(
                        r.agent_word.clone(),
                        32.,
                        Some(r.style.tone),
                        r.lane.pulse,
                    ))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(parts::title(r.title.clone(), pal).min_w_0().truncate())
                            .child(parts::quiet(format!("{} · {}", r.tool, r.project), pal)),
                    )
                    .child(StateChip::new(r.style.clone(), r.lane.pulse)),
            )
            .child(Lane::new("work-lane", r.lane.clone(), true, 0.))
            .child(
                h_flex()
                    .justify_between()
                    .text_size(brand::TEXT_12)
                    .text_color(c(pal.ink_3))
                    .child("2 hours ago")
                    .child("now"),
            )
            .when_some(r.loop_warning.as_ref(), |el, w| {
                el.child(crate::now::loop_warning(w, &r.id, pal, &on_action))
            })
            .when(
                props.is_stopped && props.can_continue && props.tab != WorkTab::Handover,
                |el| el.child(stop_hero_card(props, pal, &on_action)),
            )
            .into_any_element(),
        None => parts::quiet("This session is no longer on the board.", pal).into_any_element(),
    };

    let tab_btn = |id: &'static str, label: String, tab: WorkTab| {
        let cb = on_action.clone();
        Button::new(id)
            .ghost()
            .small()
            .label(label)
            .selected(props.tab == tab)
            .on_click(move |_, window, cx| cb.emit(Action::SetWorkTab(tab), window, cx))
    };

    let plan_label = if props.plan_detail.total > 0 {
        format!(
            "Plan ({}/{})",
            props.plan_detail.done, props.plan_detail.total
        )
    } else {
        "Plan".into()
    };
    let files_count = props.workspace_detail.workspaces.len();
    let files_label = if files_count > 0 {
        format!("Project files ({files_count})")
    } else {
        "Project files".into()
    };

    let continue_btn: Option<AnyElement> = if props.tab == WorkTab::Handover {
        let dot = if props.is_stopped {
            Some(pal.signal(Tone::Stop).mark)
        } else if props.handover_active {
            Some(pal.signal(Tone::Wait).mark)
        } else {
            None
        };
        let cb = on_action.clone();
        Some(
            h_flex()
                .id("work-tab-handover")
                .test_support()
                .role(Role::Button)
                .aria_label("Continue session")
                .h(px(30.))
                .px(px(12.))
                .gap(px(6.))
                .items_center()
                .rounded(brand::RADIUS_ROW)
                .border_1()
                .border_color(c(pal.ink))
                .bg(c(pal.surface_2))
                .text_color(c(pal.ink))
                .text_size(brand::TEXT_12)
                .font_weight(FontWeight::SEMIBOLD)
                .cursor_pointer()
                .on_click(move |_, window, cx| {
                    cb.emit(Action::SetWorkTab(WorkTab::Handover), window, cx)
                })
                .when_some(dot, |el, dot| {
                    el.child(div().size(px(6.)).rounded_full().bg(c(dot)))
                })
                .child("Continue")
                .into_any_element(),
        )
    } else if props.can_continue {
        let cb = on_action.clone();
        let suggested_word = props.suggested_tool.as_ref().map(|(w, _)| w.clone());
        let label = if props.handover_active {
            "Continuing…"
        } else {
            "Continue"
        };
        Some(
            h_flex()
                .id("work-tab-handover")
                .test_support()
                .role(Role::Button)
                .aria_label("Continue session")
                .h(px(30.))
                .px(px(12.))
                .gap(px(7.))
                .items_center()
                .rounded(brand::RADIUS_ROW)
                .bg(c(pal.ink))
                .text_color(c(pal.on_ink))
                .text_size(brand::TEXT_12)
                .font_weight(FontWeight::SEMIBOLD)
                .cursor_pointer()
                .hover(|st| st.opacity(0.9))
                .on_click(move |_, window, cx| {
                    cb.emit(Action::SetWorkTab(WorkTab::Handover), window, cx)
                })
                .when(props.handover_active, |el| {
                    el.child(
                        div()
                            .size(px(6.))
                            .rounded_full()
                            .bg(c(pal.signal(Tone::Wait).mark)),
                    )
                })
                .when(!props.handover_active, |el| {
                    el.when_some(suggested_word, |el, word| {
                        el.child(ProviderIcon::on_ink(word, 14.))
                    })
                })
                .child(label)
                .when(!props.handover_active, |el| el.child("→"))
                .into_any_element(),
        )
    } else {
        None
    };

    let tab_body: AnyElement = match props.tab {
        WorkTab::Plan => plan_tab(&props.plan_detail, &props.facts, pal, &on_action),
        WorkTab::Files => workspace_tab(&props.workspace_detail, pal, &on_action),
        WorkTab::Handover => continue_panel(&props.cont, props.read_only, pal, slots, &on_action),
    };

    v_flex()
        .id("work")
        .size_full()
        .child(
            h_flex()
                .px_5()
                .py_3()
                .gap_3()
                .items_center()
                .border_b_1()
                .border_color(c(pal.line))
                .child(parts::ghost(
                    "work-back",
                    props.back_label.clone(),
                    Action::Back,
                    &on_action,
                ))
                .child(div().flex_1())
                .child(
                    h_flex()
                        .p(px(3.))
                        .gap(px(2.))
                        .rounded(brand::RADIUS_ROW)
                        .bg(c(pal.surface))
                        .child(tab_btn("work-tab-plan", plan_label, WorkTab::Plan))
                        .child(tab_btn("work-tab-files", files_label, WorkTab::Files)),
                )
                .children(continue_btn),
        )
        .child(
            div()
                .id("work-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(v_flex().p_5().gap_4().child(head).child(tab_body)),
        )
        .into_any_element()
}
