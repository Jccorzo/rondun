//! A project's recent plans. The selected file uses the same reader as Docs.
use super::*;
use desktop_model::files::FileOrder;
use desktop_model::plans::{PlanOpenedProps, PlanRowProps, PlanStateProps};
use desktop_model::props::PlanProgressProps;

pub(super) fn order_controls(
    order: FileOrder,
    pal: &Palette,
    cb: &UiCallback<Action>,
) -> gpui_kit::Div {
    let by_name = matches!(order, FileOrder::Name | FileOrder::NameDesc);
    let name = if order == FileOrder::Name {
        "Name ↑"
    } else if by_name {
        "Name ↓"
    } else {
        "Name"
    };
    let date = match order {
        FileOrder::Recent => "Updated ↓",
        FileOrder::Oldest => "Updated ↑",
        _ => "Updated",
    };
    let segment = |id: &'static str, label: &'static str, selected, next| {
        let cb = cb.clone();
        parts::segment(id, label, selected, pal)
            .on_click(move |_, w, cx| cb.emit(Action::SetFileOrder(next), w, cx))
    };
    parts::segments(pal)
        .child(segment(
            "files-order-name",
            name,
            by_name,
            if order == FileOrder::Name {
                FileOrder::NameDesc
            } else {
                FileOrder::Name
            },
        ))
        .child(segment(
            "files-order-date",
            date,
            !by_name,
            if order == FileOrder::Recent {
                FileOrder::Oldest
            } else {
                FileOrder::Recent
            },
        ))
}

fn title(title: &str, private: bool, pal: &Palette, large: bool) -> gpui_kit::Div {
    let icon = if private { "lock" } else { "team" };
    let text = if large {
        parts::heading(title.to_owned(), pal)
    } else {
        parts::body(title.to_owned(), pal)
            .font_weight(FontWeight::MEDIUM)
            .truncate()
    };
    h_flex()
        .items_start()
        .gap_2()
        .min_w_0()
        .child(
            h_flex()
                .flex_none()
                .w(px(15.))
                .h(px(if large { 22. } else { 19. }))
                .items_center()
                .child(UiIcon::muted(icon, 15.)),
        )
        .child(text.flex_1().min_w_0())
}

/// Where a plan stands, if no title of a group says it, and how far it is.
fn progress(
    state: Option<&PlanStateProps>,
    progress: Option<&PlanProgressProps>,
    pal: &Palette,
) -> gpui_kit::Div {
    h_flex()
        .items_center()
        .gap_2()
        .flex_wrap()
        .when_some(state, |row, s| {
            row.child(parts::quiet(s.words.clone(), pal).text_color(c(pal.signal(s.tone).text)))
        })
        .when_some(progress, |row, p| {
            row.child(PlanBar::new(p.done, p.total, 64., true))
        })
        .when_some(state.and_then(|s| s.note.clone()), |row, note| {
            row.child(parts::quiet(note, pal))
        })
}

fn details(
    o: &OpenProjectProps,
    plan: &PlanOpenedProps,
    h: &HistoryProps,
    pal: &Palette,
    cb: &UiCallback<Action>,
) -> AnyElement {
    let mut panel = v_flex()
        .w_full()
        .min_w_0()
        .p_4()
        .gap_3()
        .bg(c(pal.surface))
        .child(title(&plan.title, plan.private, pal, true))
        .child(progress(Some(&plan.state), plan.progress.as_ref(), pal))
        .child(
            parts::primary(
                "open-full-plan",
                "Open full plan",
                Action::OpenFileFullScreen(o.project.id.clone(), plan.file.clone()),
                cb,
            )
            .accessibility_label("Open full plan"),
        )
        .child(parts::quiet(plan.path.clone(), pal));
    if h.steps.is_empty() {
        return panel
            .child(content_viewer(
                &h.file,
                &h.content,
                ContentFormat::Rendered,
                false,
                pal,
            ))
            .into_any_element();
    }
    if let Some(line) = h.content.text.as_deref().and_then(|t| {
        t.lines()
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.starts_with(['#', '-', '*', '+', '[', '>', '`', '!']))
    }) {
        panel = panel.child(parts::body(line.to_owned(), pal));
    }
    let next = h
        .steps
        .iter()
        .position(|s| s.status == "in_progress")
        .or_else(|| h.steps.iter().position(|s| s.status == "pending"));
    if let Some(i) = next {
        panel = panel.child(
            v_flex()
                .p_3()
                .gap_1()
                .rounded(brand::RADIUS_CONTROL)
                .bg(c(pal.ground))
                .child(parts::quiet(
                    if h.steps[i].status == "in_progress" {
                        "Current step"
                    } else {
                        "Next step"
                    },
                    pal,
                ))
                .child(parts::body(h.steps[i].text.clone(), pal)),
        );
    }
    let point = |s: &desktop_model::props::PlanStepProps| {
        h_flex()
            .items_start()
            .gap_2()
            .child(
                parts::quiet(s.label.clone(), pal)
                    .w(px(58.))
                    .flex_none()
                    .text_color(c(pal.signal(s.tone).text)),
            )
            .child(parts::body(s.text.clone(), pal).min_w_0().flex_1())
    };
    panel = panel.children(
        h.steps
            .iter()
            .enumerate()
            .filter(|(i, s)| Some(*i) != next && s.status != "done")
            .map(|(_, s)| point(s)),
    );
    let done = h.steps.iter().filter(|s| s.status == "done").count();
    if done > 0 {
        let expanded = o.browser.completed;
        panel = panel
            .child(parts::ghost(
                "plan-completed",
                format!("{} Completed ({done})", if expanded { "⌄" } else { "›" }),
                Action::ToggleCompletedSteps,
                cb,
            ))
            .when(expanded, |el| {
                el.children(h.steps.iter().filter(|s| s.status == "done").map(point))
            });
    }
    if h.content.truncated {
        panel = panel.child(parts::quiet(
            "Partial preview. Open the file to see all steps.",
            pal,
        ));
    }
    panel.into_any_element()
}

pub(super) fn render(
    width: Pixels,
    inline: bool,
    o: &OpenProjectProps,
    pal: &Palette,
    cb: &UiCallback<Action>,
) -> AnyElement {
    if let Some(message) = &o.plans.message {
        return v_flex()
            .flex_1()
            .items_center()
            .justify_center()
            .child(parts::quiet(message.clone(), pal))
            .into_any_element();
    }
    let selected = o.plans.opened.as_ref().zip(o.history.as_ref());
    let list = div()
        .id("project-plan-list")
        .size_full()
        .overflow_y_scroll()
        .children(
            o.plans
                .groups
                .iter()
                .flat_map(|g| &g.rows)
                .map(|p: &PlanRowProps| {
                    let active = selected.is_some_and(|(plan, _)| plan.file == p.file);
                    let file = p.file.clone();
                    let project = p.project_id.clone();
                    let action = cb.clone();
                    let open = p.open.clone();
                    let row = v_flex()
                        .id(SharedString::from(format!("project-plan-{}", p.file)))
                        .test_support()
                        .role(Role::Button)
                        .aria_label(SharedString::from(p.spoken.clone()))
                        .cursor_pointer()
                        .px_4()
                        .py_3()
                        .gap_1()
                        .border_b_1()
                        .border_color(c(pal.line))
                        .hover(|st| st.bg(c(pal.surface)))
                        .when(active, |el| el.bg(c(pal.surface_2)))
                        .on_click(move |ev, w, cx| {
                            action.emit(
                                if ev.click_count() >= 2 {
                                    Action::OpenFileFullScreen(project.clone(), file.clone())
                                } else {
                                    open.clone()
                                },
                                w,
                                cx,
                            )
                        })
                        .child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .child(title(&p.title, p.private, pal, false).flex_1())
                                .child(parts::quiet(p.when.clone(), pal).flex_none()),
                        )
                        .child(div().pl(px(23.)).child(progress(
                            p.state.as_ref(),
                            p.progress.as_ref(),
                            pal,
                        )));
                    div()
                        .child(row)
                        .when_some(selected.filter(|_| inline && active), |el, (plan, h)| {
                            el.child(details(o, plan, h, pal, cb))
                        })
                }),
        );
    let body = if inline {
        list.into_any_element()
    } else {
        let inspector = if let Some((p, h)) = selected {
            div()
                .id(SharedString::from(format!("plan-detail-{}", p.file)))
                .size_full()
                .overflow_y_scroll()
                .child(details(o, p, h, pal, cb))
                .into_any_element()
        } else {
            v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .gap_2()
                .child(UiIcon::muted("plans", 22.))
                .child(parts::quiet("Select a plan to see its steps.", pal))
                .into_any_element()
        };
        h_resizable("project-plans-split")
            .child(
                resizable_panel()
                    .size_range(px(300.)..Pixels::MAX)
                    .child(list),
            )
            .child(
                resizable_panel()
                    .size(width)
                    .size_range(px(260.)..Pixels::MAX)
                    .fixed()
                    .child(inspector),
            )
            .into_any_element()
    };
    let summary = o.plans.header.sentences[0].clone();
    v_flex()
        .flex_1()
        .min_h_0()
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .flex_wrap()
                .px_4()
                .py_2()
                .child(parts::quiet(summary, pal))
                .child(order_controls(o.plans.sort.unwrap_or(FileOrder::Recent), pal, cb)),
        )
        .when_some(o.web_enabled, |el, on| {
            let cb = cb.clone();
            let project = o.project.id.clone();
            let label = if on { "Stop web launches" } else { "Allow web launches" };
            let note = if on {
                "Your account can start agents on this computer without confirmation until you quit or disconnect."
            } else {
                "Let your account start agents for this project on this computer without confirmation while Rondun is open."
            };
            el.child(
                h_flex()
                    .px_4()
                    .py_2()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        parts::segment("web-launches", label, on, pal)
                            .on_click(move |_, w, cx| cb.emit(Action::WebPlans(project.clone(), !on), w, cx)),
                    )
                    .child(parts::quiet(note, pal)),
            )
        })
        .child(div().flex_1().min_h_0().child(body))
        .into_any_element()
}
