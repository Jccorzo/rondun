//! A project's plans, and the opened one beside them with the box that says how it stands to the
//! others. Its file uses the same reader as Docs.
use super::*;
use crate::plan_keys::{ListKeys, Stop, focus_of, step_plans};
use crate::plan_menu::{self, More};
use crate::plan_picker;
use crate::plans::{LINE, button, counts, group_heading, list_width, said, tag};
use desktop_model::files::FileOrder;
use desktop_model::plans::{
    PieceProps, PlanAsk, PlanBoxItemProps, PlanButtonProps, PlanGestureProps, PlanOpenedProps,
    PlanRowProps, PlanStateProps, PlanUnderProps,
};
use desktop_model::props::PlanProgressProps;
use gpui_kit::component::ThemeStyled as _;
use gpui_kit::{DispatchPhase, Entity, FocusHandle, MouseDownEvent, canvas};

/// Name and Updated. `by_order`: "Order" stands before them, and is chosen for `None`.
pub(super) fn order_controls(
    order: Option<FileOrder>,
    by_order: bool,
    pal: &Palette,
    cb: &UiCallback<Action>,
) -> gpui_kit::Div {
    let by_name = matches!(order, Some(FileOrder::Name | FileOrder::NameDesc));
    let by_date = matches!(order, Some(FileOrder::Recent | FileOrder::Oldest));
    let name = if order == Some(FileOrder::Name) {
        "Name ↑"
    } else if by_name {
        "Name ↓"
    } else {
        "Name"
    };
    let date = match order {
        Some(FileOrder::Recent) => "Updated ↓",
        Some(FileOrder::Oldest) => "Updated ↑",
        _ => "Updated",
    };
    let segment = |id: &'static str, label: &'static str, selected, action: Action| {
        let cb = cb.clone();
        parts::segment(id, label, selected, pal)
            .on_click(move |_, w, cx| cb.emit(action.clone(), w, cx))
    };
    parts::segments(pal)
        .when(by_order, |el| {
            let chosen = order.is_none();
            el.child(segment(
                "files-order-plan",
                "Order",
                chosen,
                Action::ShowPlanOrder,
            ))
        })
        .child(segment(
            "files-order-name",
            name,
            by_name,
            Action::SetFileOrder(if order == Some(FileOrder::Name) {
                FileOrder::NameDesc
            } else {
                FileOrder::Name
            }),
        ))
        .child(segment(
            "files-order-date",
            date,
            by_date,
            Action::SetFileOrder(if order == Some(FileOrder::Recent) {
                FileOrder::Oldest
            } else {
                FileOrder::Recent
            }),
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

/// A way to another plan. The line under it is dark while it is pointed at or has the focus.
fn link(
    id: String,
    text: &str,
    open: &Action,
    pal: &Palette,
    cb: &UiCallback<Action>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let focus = focus_of(id.clone(), window, cx).tab_index(0).tab_stop(true);
    let held = focus.is_focused(window) && window.last_input_was_keyboard();
    let (cb, open, ink) = (cb.clone(), open.clone(), c(pal.ink));
    div()
        .id(SharedString::from(id))
        .test_support()
        .track_focus(&focus)
        .role(Role::Link)
        .aria_label(SharedString::from(text.to_owned()))
        .min_w_0()
        .text_color(ink)
        .underline()
        .text_decoration_color(if held { ink } else { c(pal.line_strong) })
        .hover(move |st| st.text_decoration_color(ink))
        .cursor_pointer()
        .rounded(brand::RADIUS_MARK)
        .when(held, |el| el.focus_ring_style(window, cx))
        .on_click(move |ev, window, cx| {
            cx.stop_propagation();
            if parts::is_first(ev) {
                cb.emit(open.clone(), window, cx);
            }
        })
        .child(text.to_owned())
        .into_any_element()
}

/// A sentence of the box in which the names of plans lead to them.
fn with_links(
    id: &str,
    pieces: &[PieceProps],
    pal: &Palette,
    cb: &UiCallback<Action>,
    window: &mut Window,
    cx: &mut App,
) -> gpui_kit::Div {
    let pieces = pieces.iter().enumerate().map(|(n, p)| match &p.open {
        Some(open) => link(format!("{id}-{n}"), &p.text, open, pal, cb, window, cx),
        None => said(std::slice::from_ref(p), pal).into_any_element(),
    });
    let pieces: Vec<AnyElement> = pieces.collect();
    h_flex()
        .flex_wrap()
        .items_baseline()
        .line_height(px(LINE))
        .children(pieces)
}

/// One plan or one wait, what is said of it, and its button.
fn box_item(
    id: &str,
    item: &PlanBoxItemProps,
    pal: &Palette,
    cb: &UiCallback<Action>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    // What the plan waits for or is a part of is said with more than its name.
    let strong = item.button.is_some() || !item.under.is_empty();
    let leads = item.words.iter().any(|p| p.open.is_some());
    let mut words = if leads || !strong {
        with_links(id, &item.words, pal, cb, window, cx)
    } else {
        let words: String = item.words.iter().map(|p| p.text.as_str()).collect();
        parts::body(words, pal).line_height(px(LINE))
    };
    if leads || strong {
        words = words.text_size(brand::TEXT_13);
    }
    if strong {
        words = words.font_weight(FontWeight::MEDIUM);
    }
    let under = item.under.iter().enumerate().map(|(n, line)| {
        if line.iter().any(|p| p.open.is_some()) {
            with_links(&format!("{id}-under-{n}"), line, pal, cb, window, cx)
                .text_size(brand::TEXT_12)
        } else {
            said(line, pal)
        }
    });
    let under: Vec<gpui_kit::Div> = under.collect();
    h_flex()
        .items_start()
        .gap_3()
        .child(v_flex().flex_1().min_w_0().child(words).children(under))
        .children(item.button.as_ref().map(|b| box_button(b, cb)))
        .into_any_element()
}

/// Its name is that of the wait it ends: the button that comes in its place is another one,
/// which a second press of Return must not reach.
fn box_button(b: &PlanButtonProps, cb: &UiCallback<Action>) -> Button {
    let (cb, action) = (cb.clone(), b.action.clone());
    let did_it =
        matches!(&b.action, Action::ChangePlan { ask, .. } if matches!(ask, PlanAsk::DidIt(_)));
    Button::new(SharedString::from(format!("plan-box-{}", b.spoken)))
        .outline()
        .small()
        .accessibility_label(b.spoken.clone())
        .flex_none()
        .h(px(28.))
        .px_3()
        .disabled(!b.enabled)
        .on_click(move |ev, window, cx| {
            if parts::is_first(ev) {
                cb.emit(action.clone(), window, cx);
            }
        })
        .child(
            h_flex()
                .gap_1()
                .when(did_it, |el| el.child(UiIcon::new("check", 13.)))
                .child(b.label.clone()),
        )
}

/// How the opened plan stands to the others.
fn plan_box(
    plan: &PlanOpenedProps,
    pal: &Palette,
    cb: &UiCallback<Action>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let mut rows = Vec::new();
    for (r, row) in plan.rows.iter().enumerate() {
        let mut values = v_flex().flex_1().min_w_0().gap_1();
        for (i, item) in row.items.iter().enumerate() {
            let id = format!("plan-link-{}-{r}-{i}", plan.file);
            let after = i > 0 && item.button.is_some();
            let item = box_item(&id, item, pal, cb, window, cx);
            values = values.child(div().when(after, |el| el.mt_2()).child(item));
        }
        values = values.children(row.says.iter().map(|s| said(s, pal)));
        let title = row.title.clone().map(|title| {
            parts::quiet(title, pal)
                .w(px(62.))
                .flex_none()
                .line_height(px(LINE))
        });
        rows.push(
            h_flex()
                .id(SharedString::from(format!("plan-in-box-{r}")))
                .test_support()
                .role(Role::Group)
                .aria_label(SharedString::from(row.spoken.clone()))
                .items_start()
                .gap_3()
                .children(title)
                .child(values),
        );
    }
    v_flex()
        .p_3()
        .gap_3()
        .rounded(brand::RADIUS_CONTROL)
        .bg(c(pal.ground))
        .children(rows)
        .into_any_element()
}

/// The first line of the panel: the lock or the team, the full title, and "…".
fn title_line(
    plan: &PlanOpenedProps,
    menu: Option<&PlanGestureProps>,
    picker: Option<AnyElement>,
    pal: &Palette,
    cb: &UiCallback<Action>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let title = title(&plan.title, plan.private, pal, true);
    let Some(props) = &plan.more else {
        return title.into_any_element();
    };
    let focus = focus_of(format!("plan-opened-more-{}", plan.file), window, cx);
    let more = More {
        file: &plan.file,
        props,
        menu: match menu {
            Some(PlanGestureProps::Menu(m)) => Some(m),
            _ => None,
        },
        quiet: picker.is_none(),
        focus: &focus.tab_index(0).tab_stop(true),
    };
    let more = plan_menu::more(more, cb, window, cx);
    let picker = picker.map(|p| plan_menu::under(plan_menu::UNDER_MORE, p, cb, window));
    h_flex()
        .items_start()
        .gap_2()
        .child(title.flex_1())
        .child(
            div()
                .relative()
                .flex_none()
                .my(px(-3.))
                .child(more)
                .children(picker),
        )
        .into_any_element()
}

/// The opened plan, from the top.
struct Panel<'a> {
    o: &'a OpenProjectProps,
    plan: &'a PlanOpenedProps,
    file: &'a HistoryProps,
    picker: Option<AnyElement>,
}

fn details(
    p: Panel<'_>,
    pal: &Palette,
    cb: &UiCallback<Action>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let Panel {
        o,
        plan,
        file: h,
        picker,
    } = p;
    let start = plan.button.as_ref().map(|b| {
        let focus: FocusHandle = focus_of(format!("plan-opened-button-{}", b.label), window, cx);
        let focus = focus.tab_index(0).tab_stop(true);
        button(&plan.file, b, &focus, pal, cb, window, cx)
    });
    let mut panel = v_flex()
        .id("plan-opened")
        .test_support()
        .role(Role::Group)
        .aria_label(SharedString::from(plan.title.clone()))
        .w_full()
        .min_w_0()
        .p_4()
        .gap_3()
        .bg(c(pal.surface))
        .child(title_line(
            plan,
            o.plans.gesture.as_ref(),
            picker,
            pal,
            cb,
            window,
            cx,
        ))
        .child(
            h_flex()
                .items_center()
                .gap_2()
                .child(progress(Some(&plan.state), plan.progress.as_ref(), pal).flex_1())
                .children(start),
        )
        .child(
            parts::primary(
                "open-full-plan",
                "Open full plan",
                Action::OpenFileFullScreen(o.project.id.clone(), plan.file.clone()),
                cb,
            )
            .accessibility_label("Open full plan"),
        )
        .child(parts::quiet(plan.path.clone(), pal))
        .when(!plan.rows.is_empty(), |el| {
            el.child(plan_box(plan, pal, cb, window, cx))
        });
    if h.steps.is_empty() {
        return panel
            .child(content_viewer(
                &h.file,
                &ContentProps {
                    text: plan.text.clone(),
                    ..h.content.clone()
                },
                ContentFormat::Rendered,
                false,
                pal,
            ))
            .into_any_element();
    }
    if let Some(line) = plan.text.as_deref().and_then(|t| {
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

/// The plan whose row the first click of a double click fell on. That click may have opened the tab
/// or moved its rows, and then the second one falls on the row of another plan.
type FirstClick = Entity<Option<String>>;

/// Forgets the row at the first press of each click, wherever it is.
fn forget_first_click(first: &FirstClick) -> impl IntoElement {
    let first = first.clone();
    let listen = move |_, (), window: &mut Window, _: &mut App| {
        window.on_mouse_event(move |ev: &MouseDownEvent, phase, _, cx| {
            if phase == DispatchPhase::Capture && ev.click_count < 2 {
                first.update(cx, |file, _| *file = None);
            }
        });
    };
    canvas(|_, _, _| (), listen).absolute().size_0()
}

/// One plan of the tab: its title, its bar or the sentence about its order, and the lines under it.
/// In a project without an order it is as it always was: the title, and the bar.
struct TabRow<'a> {
    plan: &'a PlanRowProps,
    /// An order is written in the project.
    ordered: bool,
    /// The plan is opened.
    open: bool,
    keys: (FocusHandle, bool),
    first_click: FirstClick,
}

fn row(r: TabRow<'_>, pal: &Palette, cb: &UiCallback<Action>) -> AnyElement {
    let TabRow {
        plan: p,
        ordered,
        open: active,
        keys: (focus, ring),
        first_click,
    } = r;
    // On the ground of the opened plan amber words are too weak.
    let on = Palette {
        warn_text: if active { pal.ink } else { pal.warn_text },
        ..*pal
    };
    let (project, file) = (p.project_id.clone(), p.file.clone());
    let (action, open) = (cb.clone(), p.open.clone());
    let indent = px(if ordered { 21.5 } else { 23. });
    let line = |u: &PlanUnderProps| {
        let arrow = h_flex().w(px(15.)).h(px(LINE)).flex_none().items_center();
        h_flex()
            .items_start()
            .gap_2()
            .child(arrow.when(u.arrow, |el| el.child(UiIcon::new("after", 14.))))
            .child(said(&u.words, &on).flex_1())
    };
    let ink = c(pal.ink);
    // Where it stands and its bar; the bar is left out where a sentence says how it stands.
    let bar = p.state.is_some() || p.sentence.is_empty();
    let far = bar.then_some(p.progress.as_ref()).flatten();
    v_flex()
        .id(SharedString::from(format!("project-plan-{}", p.file)))
        .test_support()
        .track_focus(&focus)
        .role(Role::ListItem)
        .aria_label(SharedString::from(p.spoken.clone()))
        .relative()
        .cursor_pointer()
        .px_4()
        .map(|el| match ordered {
            true => el.py(px(7.)).gap(px(2.)),
            false => el.py_3().gap_1(),
        })
        .border_b_1()
        .border_color(c(pal.line))
        .hover(|st| st.bg(c(pal.surface)))
        .when(active, |el| el.bg(c(pal.surface_2)))
        .on_click(move |ev, w, cx| {
            if parts::is_first(ev) {
                first_click.update(cx, |first, _| *first = Some(file.clone()));
                action.emit(open.clone(), w, cx);
            } else if first_click.read(cx).as_ref() == Some(&file) {
                let full = Action::OpenFileFullScreen(project.clone(), file.clone());
                action.emit(full, w, cx);
            }
        })
        .child(
            h_flex()
                .items_center()
                .gap_2()
                .child(title(&p.title, p.private, pal, false).flex_1())
                .when(ordered, |el| {
                    el.children(
                        p.session_style
                            .as_ref()
                            .map(|s| tag(s.word.clone(), s.tone, pal)),
                    )
                    .children(p.provenance.clone().map(|who| tag(who, Tone::Wait, pal)))
                })
                .child(parts::quiet(p.when.clone(), pal).flex_none()),
        )
        .when(p.state.is_some() || far.is_some(), |el| {
            el.child(div().pl(indent).child(progress(p.state.as_ref(), far, pal)))
        })
        .when(!p.sentence.is_empty(), |el| {
            el.child(said(&p.sentence, &on).pl(indent))
        })
        .children(p.under.iter().map(line))
        // Around the row there is no room for its ring, so it is inside.
        .when(ring, |el| {
            let edge = |radius| div().absolute().rounded(radius);
            let halo = edge(brand::RADIUS_ROW)
                .inset_0()
                .border_3()
                .border_color(ink.opacity(0.5));
            let line = edge(brand::RADIUS_ROW - px(3.))
                .inset(px(3.))
                .border_1()
                .border_color(ink);
            el.child(halo).child(line)
        })
        .into_any_element()
}

pub(super) fn render(
    room: &Room,
    o: &OpenProjectProps,
    pal: &Palette,
    slots: &mut UiSlots,
    cb: &UiCallback<Action>,
    window: &mut Window,
    cx: &mut App,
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
    let scroll = parts::search_scroll("project-plans-scroll", &o.project.id, window, cx);
    let full = o.history.as_ref().is_some_and(|h| h.full_screen);
    let keys = ListKeys::of(
        "project-plans-keys",
        scroll,
        room.covered || full,
        window,
        cx,
    );
    let picker = match &o.plans.gesture {
        Some(PlanGestureProps::Picker(p)) => {
            let width = match room.inline {
                true => list_width(&keys.scroll, window),
                false => window.viewport_size().width,
            };
            Some(plan_picker::picker(p, width, slots, cb, window, cx))
        }
        _ => None,
    };
    let mut panel = selected.map(|(plan, file)| {
        let p = Panel {
            o,
            plan,
            file,
            picker,
        };
        details(p, pal, cb, window, cx)
    });
    let first_click = window.use_keyed_state("project-plans-first-click", cx, |_, _| None);
    let free = o.plans.header.can_start.as_ref().map(|b| &b.file);
    let (mut items, mut rows, mut lead, mut stop) = (Vec::new(), Vec::new(), None, None);
    for g in &o.plans.groups {
        let heading = items.len();
        if !g.title.is_empty() {
            items.push(
                group_heading(g, room.inline, false, pal)
                    .px_4()
                    .into_any_element(),
            );
        }
        let first = items.len();
        for p in &g.rows {
            let at = o.plans.stop.as_ref() == Some(&p.file);
            let row_keys = keys.row(&p.file, None, at, window, cx);
            let ix = items.len();
            if at {
                stop = Some(Stop {
                    file: p.file.clone(),
                    ix,
                    from: if ix == first { heading } else { ix },
                });
            }
            if free == Some(&p.file) {
                lead = Some((p.file.clone(), row_keys.row.clone(), heading));
            }
            rows.push((p.file.clone(), row_keys.row.clone()));
            let tab_row = TabRow {
                plan: p,
                ordered: o.plans.has_order,
                open: selected.is_some_and(|(plan, _)| plan.file == p.file),
                keys: (row_keys.row, row_keys.ring),
                first_click: first_click.clone(),
            };
            items.push(row(tab_row, pal, cb));
            if room.inline && selected.is_some_and(|(plan, _)| plan.row.as_ref() == Some(&p.file)) {
                items.extend(panel.take());
            }
        }
    }
    items.push(div().h_4().into_any_element());
    keys.follow(stop, rows, cb, window, cx);
    let list = div()
        .id("project-plan-list")
        .test_support()
        .role(Role::List)
        .track_focus(&keys.list)
        .track_scroll(&keys.scroll)
        .size_full()
        .overflow_y_scroll()
        .on_key_down(step_plans(o.plans.gesture.is_some(), cb))
        .children(items);
    let body = if room.inline {
        list.into_any_element()
    } else {
        let inspector = if let Some(((p, _), panel)) = selected.zip(panel) {
            div()
                .id(SharedString::from(format!("plan-detail-{}", p.file)))
                .size_full()
                .overflow_y_scroll()
                .child(panel)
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
                    .size(room.inspector)
                    .size_range(px(260.)..Pixels::MAX)
                    .fixed()
                    .child(inspector),
            )
            .into_any_element()
    };
    let summary = match &o.plans.header.sentences[..] {
        [one] => parts::quiet(one.clone(), pal).into_any_element(),
        _ => {
            let keys = keys.clone();
            let lead = move |window: &mut Window, cx: &mut App| {
                if let Some((file, row, heading)) = &lead {
                    keys.lead(file, row, *heading, window, cx);
                }
            };
            counts(&o.plans.header, lead, pal, window, cx)
        }
    };
    v_flex()
        .flex_1()
        .min_h_0()
        .child(forget_first_click(&first_click))
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .flex_wrap()
                .px_4()
                .py_2()
                .child(summary)
                .child(order_controls(o.plans.sort, o.plans.has_order, pal, cb)),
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
