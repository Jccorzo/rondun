//! Session Detail: compact header + timeline lane + single tabbed body:
//! - `Plan`: structured checklist of completed, in-progress, and remaining plan steps
//! - `Project files`: clickable project workspace permissions and calm Wrote/Read file ledger
//! - `Handover`: clean Continue panel with provider icons and working Cancel button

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
            .gap_1()
            .child(parts::body("No saved plan for this session yet.", pal))
            .child(parts::quiet(
                "When the provider writes or approves a plan, each step and its progress tracks here.",
                pal,
            ))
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
                    .rounded(brand::RADIUS_CONTROL)
                    .bg(c(pal.surface))
                    .border_1()
                    .border_color(c(pal.line))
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
                        .border_1()
                        .border_color(c(pal.line))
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
                                .when(is_doing, |r| r.bg(c(pal.surface)))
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
                            .rounded(brand::RADIUS_CONTROL)
                            .border_1()
                            .border_color(c(pal.line))
                            .cursor_pointer()
                            .hover(|st| st.bg(c(pal.surface)))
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
                            .border_1()
                            .border_color(c(pal.line))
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

fn continue_panel(
    p: &ContinueProps,
    read_only: bool,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let panel = v_flex()
        .id("continue")
        .test_support()
        .role(Role::Region)
        .aria_label("Continue")
        .gap_3()
        .p_4()
        .rounded(brand::RADIUS_PANEL)
        .border_1()
        .border_color(c(pal.line))
        .bg(c(pal.surface));
    if p.phase == ContinuePhase::Closed {
        return if p.allowed && !read_only {
            panel
                .child(parts::heading("Continue in another provider", pal))
                .child(parts::quiet(
                    "Another provider picks the work up from its last save point. You see what moves before anything moves.",
                    pal,
                ))
                .child(h_flex().child(parts::primary(
                    "open-continue",
                    "Continue in another provider…",
                    Action::OpenContinue,
                    on_action,
                )))
                .into_any_element()
        } else {
            panel
                .child(parts::heading("Continue in another provider", pal))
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
    let picking = p.phase == ContinuePhase::Picking;
    let any_picked = p.tools.iter().any(|t| t.selected);
    let tools = v_flex()
        .gap_1()
        .children(p.tools.iter().enumerate().map(|(i, t)| {
            let cb = on_action.clone();
            let word = t.word.clone();
            let enabled = t.enabled && picking;
            h_flex()
                .id(("tool-choice", i))
                .test_support()
                .role(Role::RadioButton)
                .aria_label(SharedString::from(t.name.clone()))
                .gap_2()
                .items_center()
                .h(px(30.))
                .px_2()
                .rounded(brand::RADIUS_CONTROL)
                .when(t.selected, |el| el.bg(c(pal.surface_2)))
                .when(enabled, |el| {
                    el.cursor_pointer()
                        .hover(|s| s.bg(c(pal.surface_2)))
                        .on_click(move |_, window, cx| {
                            cb.emit(Action::PickTool(word.clone()), window, cx)
                        })
                })
                .child(
                    div()
                        .size(px(14.))
                        .rounded_full()
                        .border_1()
                        .border_color(c(if t.enabled { pal.line_strong } else { pal.line }))
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(t.selected, |el| {
                            el.child(div().size(px(6.)).rounded_full().bg(c(pal.ink)))
                        }),
                )
                .child(ProviderIcon::muted(t.word.clone(), 14., !t.enabled))
                .child(
                    div()
                        .text_color(c(if t.enabled { pal.ink } else { pal.ink_3 }))
                        .child(t.name.clone()),
                )
                .when(!t.reason.is_empty(), |el| {
                    el.child(
                        div()
                            .text_size(brand::TEXT_12)
                            .text_color(c(pal.ink_3))
                            .child(t.reason.clone()),
                    )
                })
        }));
    let moves = h_flex()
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
        );
    let tone = match p.phase {
        ContinuePhase::Continued => Some(Tone::Ok),
        ContinuePhase::Failed => Some(Tone::Stop),
        ContinuePhase::Cancelled => Some(Tone::Off),
        ContinuePhase::Waiting | ContinuePhase::Offering | ContinuePhase::Cancelling => {
            Some(Tone::Wait)
        }
        ContinuePhase::Picking | ContinuePhase::Closed => None,
    };
    let cancel_cb = on_action.clone();
    let start_cb = on_action.clone();
    let buttons = h_flex()
        .gap_2()
        .when(picking, |el| {
            el.child(
                Button::new("start-continue")
                    .primary()
                    .small()
                    .label("Continue")
                    .disabled(!any_picked || read_only)
                    .on_click(move |_, window, cx| {
                        start_cb.emit(Action::StartContinue, window, cx)
                    }),
            )
        })
        .when(
            matches!(p.phase, ContinuePhase::Waiting) && !p.command.is_empty(),
            |el| {
                el.child(parts::primary(
                    "open-terminal",
                    p.terminal_button.clone(),
                    Action::OpenTerminal,
                    on_action,
                ))
            },
        )
        .when(
            matches!(p.phase, ContinuePhase::Offering | ContinuePhase::Cancelling),
            |el| {
                el.child(
                    Button::new("continue-busy")
                        .outline()
                        .small()
                        .label("Please wait")
                        .loading(true)
                        .disabled(true),
                )
            },
        )
        .when(
            matches!(p.phase, ContinuePhase::Picking | ContinuePhase::Waiting),
            |el| {
                el.child(
                    Button::new("cancel-continue")
                        .ghost()
                        .small()
                        .label(if picking {
                            "Cancel"
                        } else {
                            "Cancel the handover"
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
            .child(parts::quiet("Or run it yourself:", pal))
            .child(parts::copyable(
                "continue-command",
                &p.command,
                pal,
                on_action,
            ))
    });
    let message = tone
        .filter(|_| !p.message.is_empty())
        .map(|tone| parts::banner("continue-message", &p.message, tone, pal));
    if picking {
        panel
            .child(parts::heading("Continue with", pal))
            .child(tools)
            .child(moves)
            .children(command)
            .child(buttons)
    } else {
        panel
            .child(parts::heading("Continue with", pal))
            .children(message)
            .child(buttons)
            .children(command)
            .child(tools)
            .child(moves)
    }
    .into_any_element()
}

#[hot_ui::hot_ui]
pub fn render_work(
    props: &WorkProps,
    pal: &Palette,
    _slots: &mut UiSlots,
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

    let tab_body: AnyElement = match props.tab {
        WorkTab::Plan => plan_tab(&props.plan_detail, &props.facts, pal, &on_action),
        WorkTab::Files => workspace_tab(&props.workspace_detail, pal, &on_action),
        WorkTab::Handover => continue_panel(&props.cont, props.read_only, pal, &on_action),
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
                        .p(px(2.))
                        .gap(px(2.))
                        .rounded(brand::RADIUS_CONTROL)
                        .bg(c(pal.surface))
                        .border_1()
                        .border_color(c(pal.line))
                        .child(tab_btn("work-tab-plan", plan_label, WorkTab::Plan))
                        .child(tab_btn("work-tab-files", files_label, WorkTab::Files))
                        .child(tab_btn(
                            "work-tab-handover",
                            "Handover".into(),
                            WorkTab::Handover,
                        )),
                ),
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
