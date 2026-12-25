//! Live sessions share a single row layout. The inspector owns the selected item's
//! details and actions. Narrow windows show decisions below the list.

use desktop_model::now::{Filter, Group};
use desktop_model::props::{Action, LiveEmptyAction, NowProps, RowProps};
use desktop_model::sessions::{
    AnswerProps, AsideListProps, BadgeProps, CardProps, LineButtonProps, LineProps, PillProps,
    SelectedProps, SessionGroupProps, UndoLineProps,
};
use desktop_model::style::Tone;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, App, FocusHandle, FontWeight, IntoElement,
    KeyDownEvent, ParentElement as _, Role, ScrollHandle, SharedString, Styled as _,
    TestSupportExt as _, Window, div, prelude::*, px,
};
use std::cell::RefCell;
use std::rc::Rc;

use crate::brand::{self, Palette, color as c};
use crate::hot_bridge::{UiCallback, UiSlots};
use crate::links;
use crate::parts;
use crate::plan_keys::focus_of;
use crate::shell::person_badge;
use crate::widgets::{PlanBar, ProviderAvatar, ProviderIcon, UiIcon};

/// From this window width on, the selected session shows beside the list.
pub const WIDE: f32 = 1120.;

/// Both lists keep their navigation in the same place.
pub fn sessions_header(
    live: bool,
    counts: (u32, u32),
    control: Option<AnyElement>,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let tab = |id: &'static str, label: &'static str, count: u32, selected, action: Action| {
        let cb = on_action.clone();
        let text = if count == 0 {
            label.into()
        } else {
            format!("{label}  {count}")
        };
        parts::segment(id, text, selected, pal)
            .on_click(move |_, window, cx| cb.emit(action.clone(), window, cx))
    };
    let heading = h_flex()
        .items_center()
        .justify_between()
        .child(
            parts::title("Sessions", pal)
                .text_size(px(26.))
                .line_height(px(34.)),
        )
        .when(live, |el| {
            el.child(
                parts::plain(
                    "sessions-new-plan",
                    "+ New plan",
                    Action::OpenNewPlan(None, None),
                    on_action,
                )
                .h(px(30.))
                .px_3()
                .rounded(brand::RADIUS_ROW),
            )
        });
    v_flex()
        .flex_none()
        .px_6()
        .pt_5()
        .pb_3()
        .gap_3()
        .border_b_1()
        .border_color(c(pal.line))
        .child(heading)
        .child(
            h_flex()
                .items_center()
                .flex_wrap()
                .gap_2()
                .child(tab(
                    "sessions-tab-live",
                    "Live",
                    counts.0,
                    live,
                    Action::ShowNow,
                ))
                .child(tab(
                    "sessions-tab-history",
                    "History",
                    counts.1,
                    !live,
                    Action::ShowHistory,
                ))
                .child(div().flex_1())
                .children(control),
        )
        .into_any_element()
}

pub fn session_empty(
    icon: &'static str,
    title: &str,
    text: &str,
    button: Button,
    pal: &Palette,
) -> AnyElement {
    v_flex()
        .id("session-empty")
        .test_support()
        .role(Role::Status)
        .aria_label(SharedString::from(title.to_owned()))
        .w_full()
        .h(gpui_kit::relative(0.84))
        .min_h(px(268.))
        .py_8()
        .px_5()
        .items_center()
        .justify_center()
        .gap_2()
        .child(
            h_flex()
                .size(px(56.))
                .items_center()
                .justify_center()
                .rounded(px(16.))
                .bg(c(pal.surface))
                .border_1()
                .border_color(c(pal.line))
                .child(UiIcon::new(icon, 30.)),
        )
        .child(
            parts::title(title.to_owned(), pal)
                .pt_2()
                .text_size(px(18.))
                .text_center(),
        )
        .child(
            parts::quiet(text.to_owned(), pal)
                .text_size(brand::TEXT_13)
                .line_height(px(20.))
                .max_w(px(324.))
                .text_center(),
        )
        .child(
            div()
                .pt_2()
                .child(button.h(px(30.)).px_3().rounded(brand::RADIUS_ROW)),
        )
        .into_any_element()
}

/// One piece of work: icon-first 3-column layout:
/// 1. 30×30 ProviderAvatar with semantic status dot
/// 2. Title (+ exception tag only when stopped/quiet/handed-over) + calm repo / workspace text + single PlanBar
/// 3. Compact time + quick `[TargetIcon] Continue` button when attention is needed (or subtle chevron)
pub fn row(r: &RowProps, pal: &Palette, on_action: &UiCallback<Action>) -> AnyElement {
    match &r.loop_warning {
        None => row_line(r, pal, on_action, false),
        Some(w) => v_flex()
            .child(row_line(r, pal, on_action, false))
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

pub(crate) fn row_line(
    r: &RowProps,
    pal: &Palette,
    on_action: &UiCallback<Action>,
    history: bool,
) -> AnyElement {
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
        _ if history && r.title != r.tool => format!("{repo_crumb} · {}", r.tool),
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

/// The provider's tile with the person's badge on its corner (teams only); a project file's
/// card gets a file tile and no badge.
fn tile(
    agent_word: Option<&str>,
    icon: Option<&str>,
    badge: Option<&BadgeProps>,
    size: f32,
    pal: &Palette,
) -> AnyElement {
    let inner: AnyElement = match agent_word {
        Some(w) => ProviderAvatar::new(w.to_owned(), size, None, false).into_any_element(),
        None => div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(size))
            .rounded(brand::RADIUS_PANEL)
            .bg(brand::avatar_well(pal.dark))
            .child(UiIcon::new(icon.unwrap_or("file"), (size * 0.5).round()))
            .into_any_element(),
    };
    div()
        .relative()
        .flex_none()
        .child(inner)
        .when_some(badge, |el, b| {
            el.child(
                div()
                    .absolute()
                    .right(px(-3.))
                    .bottom(px(-3.))
                    .rounded_full()
                    .border_2()
                    .border_color(c(pal.card))
                    .child(person_badge(&b.initial, &b.name, b.mine, 13., pal)),
            )
        })
        .into_any_element()
}

/// The dot and the word of a status, in its colour.
fn status(text: &str, tone: Tone, pal: &Palette) -> AnyElement {
    let s = pal.signal(tone);
    h_flex()
        .flex_none()
        .gap(px(6.))
        .items_center()
        .child(div().size(px(7.)).rounded_full().bg(c(s.mark)))
        .child(
            div()
                .text_size(brand::TEXT_12)
                .text_color(c(s.text))
                .child(text.to_owned()),
        )
        .into_any_element()
}

/// "Ben · Antigravity · shop": the person first, in ink.
fn meta_line(who: Option<&str>, meta: &str, pal: &Palette) -> AnyElement {
    h_flex()
        .min_w_0()
        .gap(px(5.))
        .text_size(brand::TEXT_12)
        .text_color(c(pal.ink_2))
        .when_some(who, |el, w| {
            el.child(
                div()
                    .flex_none()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c(pal.ink_2))
                    .child(w.to_owned()),
            )
            .child(div().flex_none().child("·"))
        })
        .child(div().min_w_0().truncate().child(meta.to_owned()))
        .into_any_element()
}

/// The small number of the key that presses a button, drawn on the selected card only.
fn key_hint(key: &str, on_ink: bool, pal: &Palette) -> AnyElement {
    let ink = if on_ink { pal.on_ink } else { pal.ink_3 };
    div()
        .flex_none()
        .min_w(px(15.))
        .h(px(15.))
        .px(px(3.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .border_1()
        .border_color(c(ink))
        .opacity(0.7)
        .text_size(px(10.))
        .line_height(px(13.))
        .text_color(c(ink))
        .child(key.to_owned())
        .into_any_element()
}

/// One answer: the provider's icon and the words, and on the selected card the number of its
/// key. A disabled answer is drawn faded and does nothing.
pub(crate) fn answer(
    a: &AnswerProps,
    keys: bool,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let cb = on_action.clone();
    let action = a.action.clone();
    let enabled = a.enabled;
    let (bg, fg) = if a.primary {
        (pal.ink, pal.on_ink)
    } else {
        (pal.surface_2, pal.ink)
    };
    h_flex()
        .id(SharedString::from(format!("answer-{}", a.id)))
        .test_support()
        .role(Role::Button)
        .aria_label(SharedString::from(a.label.clone()))
        .h(px(30.))
        .px(px(11.))
        .gap(px(7.))
        .items_center()
        .rounded(px(8.))
        .bg(c(bg))
        .when(!a.primary, |el| el.border_1().border_color(c(pal.line)))
        .text_color(c(fg))
        .text_size(brand::TEXT_12)
        .font_weight(FontWeight::MEDIUM)
        .when(!enabled, |el| el.opacity(0.45))
        .when(enabled, |el| {
            el.cursor_pointer()
                .hover(|st| st.opacity(0.88))
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    cb.emit(action.clone(), window, cx)
                })
        })
        .when(keys && !a.key.is_empty(), |el| {
            el.child(key_hint(&a.key, a.primary, pal))
        })
        .when_some(a.agent_word.clone(), |el, w| {
            el.child(if a.primary {
                ProviderIcon::on_ink(w, 13.)
            } else {
                ProviderIcon::new(w, 13.)
            })
        })
        .child(a.label.clone())
        .into_any_element()
}

/// The quiet button of a card: "Not now", "Leave it", "Clear", or "Bring back".
pub(crate) fn aside_button(
    a: &AnswerProps,
    keys: bool,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let cb = on_action.clone();
    let action = a.action.clone();
    let enabled = a.enabled;
    h_flex()
        .id(SharedString::from(format!("answer-{}", a.id)))
        .test_support()
        .role(Role::Button)
        .aria_label(SharedString::from(a.label.clone()))
        .flex_none()
        .h(px(30.))
        .px(px(8.))
        .gap(px(7.))
        .items_center()
        .rounded(px(8.))
        .text_color(c(pal.ink_2))
        .text_size(brand::TEXT_12)
        .when(!enabled, |el| el.opacity(0.45))
        .when(enabled, |el| {
            el.cursor_pointer()
                .hover(|st| st.bg(c(pal.surface_2)).text_color(c(pal.ink)))
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    cb.emit(action.clone(), window, cx)
                })
        })
        .when(keys && !a.key.is_empty(), |el| {
            el.child(key_hint(&a.key, false, pal))
        })
        .child(a.label.clone())
        .into_any_element()
}

/// What a click on a card or a row does: select it beside the list, or open it.
fn open_or_select(session: &str, wide: bool) -> Action {
    if wide {
        Action::SelectSession(session.to_owned())
    } else {
        Action::OpenWork(session.to_owned())
    }
}

/// Both kinds of list item have the same geometry, selection and click target.
enum LiveRow<'a> {
    Decision(&'a CardProps),
    Session(&'a LineProps),
}

struct RowContent<'a> {
    id: String,
    title: &'a str,
    meta: &'a str,
    who: Option<&'a str>,
    agent: Option<&'a str>,
    icon: Option<&'a str>,
    badge: Option<&'a BadgeProps>,
    selected: bool,
    fallback: bool,
    spoken: &'a str,
    age: Option<&'a str>,
    detail: Option<(&'a str, Tone)>,
    click: Action,
    restore: Option<&'a AnswerProps>,
    warning: Option<(&'a desktop_model::saved::LoopWarningProps, &'a str)>,
}

fn live_row(
    row: LiveRow<'_>,
    wide: bool,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let r = match row {
        LiveRow::Decision(k) => {
            let restore = k
                .aside
                .as_ref()
                .filter(|a| matches!(a.action, Action::BringBack { .. }));
            let click = match &k.session {
                Some(id) if restore.is_some() => Action::OpenWork(id.clone()),
                Some(id) => Action::SelectSession(id.clone()),
                None => Action::SelectCard(k.id.clone()),
            };
            RowContent {
                id: format!("card-{}", k.id),
                title: &k.title,
                meta: &k.meta,
                who: k.who.as_deref(),
                agent: k.agent_word.as_deref(),
                icon: k.icon.as_deref(),
                badge: k.badge.as_ref(),
                selected: k.selected,
                fallback: false,
                spoken: &k.spoken,
                age: k.age.as_deref(),
                detail: (k.status != "Your turn").then_some((k.status.as_str(), k.tone)),
                click,
                restore,
                warning: k.loop_warning.as_ref().map(|w| (w, k.id.as_str())),
            }
        }
        LiveRow::Session(l) => {
            let detail = match &l.asks {
                Some(asks) => Some((asks.as_str(), Tone::Wait)),
                None => (!matches!(l.status.as_str(), "Working" | "Quiet")
                    && !l.status.starts_with("Quiet since "))
                .then_some((
                    l.status.strip_prefix("Working · ").unwrap_or(&l.status),
                    l.tone,
                )),
            };
            RowContent {
                id: format!("line-{}", l.session),
                title: &l.title,
                meta: &l.meta,
                who: l.who.as_deref(),
                agent: Some(l.agent_word.as_str()),
                icon: None,
                badge: l.badge.as_ref(),
                selected: l.selected,
                fallback: l.is_fallback_title,
                spoken: &l.spoken,
                age: Some(l.short_time.as_str()),
                detail,
                click: open_or_select(&l.session, wide),
                restore: None,
                warning: l.loop_warning.as_ref().map(|w| (w, l.session.as_str())),
            }
        }
    };
    let RowContent {
        id,
        title,
        meta,
        who,
        agent,
        icon,
        badge,
        selected,
        fallback,
        spoken,
        age,
        detail,
        click,
        restore,
        warning,
    } = r;
    let cb = on_action.clone();
    v_flex()
        .w_full()
        .child(
            h_flex()
                .id(SharedString::from(id))
                .test_support()
                .role(Role::Button)
                .aria_label(SharedString::from(spoken.to_owned()))
                .w_full()
                .px(px(12.))
                .py(px(9.))
                .gap(px(11.))
                .items_center()
                .when(selected, |el| {
                    el.rounded(px(8.))
                        .bg(c(pal.wait_wash))
                        .border_l_2()
                        .border_color(c(pal.wait))
                })
                .when(!selected, |el| {
                    el.border_b_1()
                        .border_color(c(pal.line))
                        .hover(|st| st.bg(c(pal.surface)))
                })
                .cursor_pointer()
                .on_click(move |_, window, cx| cb.emit(click.clone(), window, cx))
                .child(tile(agent, icon, badge, 26., pal))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(1.))
                        .child(
                            div()
                                .text_size(brand::TEXT_13)
                                .font_weight(if fallback {
                                    FontWeight::NORMAL
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .text_color(c(if fallback { pal.ink_2 } else { pal.ink }))
                                .truncate()
                                .child(title.to_owned()),
                        )
                        .child(meta_line(who, meta, pal)),
                )
                .when_some(detail, |el, (text, tone)| el.child(status(text, tone, pal)))
                .when_some(age, |el, age| {
                    el.child(
                        div()
                            .flex_none()
                            .min_w(px(44.))
                            .text_right()
                            .text_size(px(11.))
                            .text_color(c(pal.ink_2))
                            .child(age.to_owned()),
                    )
                })
                .when_some(restore, |el, a| {
                    el.child(aside_button(a, false, pal, on_action))
                }),
        )
        .when_some(warning, |el, (w, id)| {
            el.child(loop_warning(w, id, pal, on_action))
        })
        .into_any_element()
}

/// Context for a decision, kept out of the scrolling list.
fn decision(
    k: &CardProps,
    in_session: bool,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    v_flex()
        .gap_2()
        .pt_2()
        .when(!in_session, |el| {
            el.child(parts::title(k.title.clone(), pal))
        })
        .child(status(&k.status, k.tone, pal))
        .when(!k.text.is_empty(), |el| {
            el.child(parts::body(k.text.clone(), pal))
        })
        .when_some(k.reset.clone(), |el, line| {
            el.child(
                div()
                    .id(SharedString::from(format!("reset-{}", k.id)))
                    .test_support()
                    .role(Role::Status)
                    .aria_label(SharedString::from(line.clone()))
                    .text_size(brand::TEXT_13)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c(pal.ink))
                    .child(line),
            )
        })
        .when_some(k.bar.as_ref(), |el, b| {
            el.child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(PlanBar::new(b.done, b.total, 120., false))
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(c(pal.ink_3))
                            .child(b.text.clone()),
                    ),
            )
        })
        .child(
            h_flex()
                .flex_wrap()
                .gap_2()
                .items_center()
                .children(
                    k.answers
                        .iter()
                        .filter(|a| {
                            !in_session
                                || !matches!(
                                    a.action,
                                    Action::OpenWork(_) | Action::AskReview { .. }
                                )
                        })
                        .map(|a| answer(a, k.keys, pal, on_action)),
                )
                .when_some(k.aside.as_ref(), |el, a| {
                    el.child(aside_button(a, k.keys, pal, on_action))
                }),
        )
        .when_some(k.note.as_ref().filter(|_| !in_session), |el, note| {
            el.child(parts::quiet(note.clone(), pal))
        })
        .into_any_element()
}

fn group_label(title: &str) -> &str {
    match title {
        "Your turn" => "Ready for your reply",
        "Needs you" => "Needs attention",
        "All" => "All statuses",
        _ => title,
    }
}

fn group_heading(g: &SessionGroupProps, pal: &Palette) -> AnyElement {
    let tone = match g.group {
        Group::Working => Tone::Ok,
        Group::YourTurn => Tone::Wait,
        Group::NeedsYou => Tone::Stop,
        _ => Tone::Off,
    };
    h_flex()
        .gap_2()
        .items_center()
        .pb_2()
        .id(SharedString::from(format!("group-{}", g.title)))
        .test_support()
        .role(Role::Group)
        .aria_label(SharedString::from(format!(
            "{}, {}",
            group_label(&g.title),
            g.count
        )))
        .child(
            div()
                .size(px(7.))
                .rounded_full()
                .bg(c(pal.signal(tone).mark)),
        )
        .child(
            div()
                .text_size(brand::TEXT_13)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(c(pal.signal(tone).text))
                .child(group_label(&g.title).to_owned()),
        )
        .child(parts::quiet(g.count.to_string(), pal))
        .into_any_element()
}

/// The list's items, each a child of the scrolling list of its own, so the list can scroll the
/// selected one into view: the groups' headings, cards and rows, then the cards put aside. Also
/// the place of the selected card or row, and its id.
fn list_items(
    props: &NowProps,
    wide: bool,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> (Vec<AnyElement>, Option<(usize, String)>) {
    let dim = props.look.stale_since.is_some();
    let mut items = Vec::new();
    let mut chosen = None;
    let item = |el: AnyElement| {
        v_flex()
            .w_full()
            .px_6()
            .when(dim, |d| d.opacity(0.6))
            .child(el)
            .into_any_element()
    };
    for (i, g) in props.groups.iter().enumerate() {
        items.push(
            v_flex()
                .w_full()
                .px_6()
                .when(i == 0, |d| d.pt_3())
                .when(i > 0, |d| d.pt_6())
                .when(dim, |d| d.opacity(0.6))
                .child(group_heading(g, pal))
                .into_any_element(),
        );
        for k in &g.cards {
            if k.selected {
                chosen = Some((items.len(), k.id.clone()));
            }
            items.push(item(live_row(LiveRow::Decision(k), wide, pal, on_action)));
        }
        for l in &g.lines {
            if l.selected {
                chosen = Some((items.len(), l.session.clone()));
            }
            items.push(item(live_row(LiveRow::Session(l), wide, pal, on_action)));
        }
    }
    items.push(div().h_6().into_any_element());
    push_aside(&mut items, &mut chosen, props, wide, pal, on_action);
    (items, chosen)
}

/// The cards put aside, after the list: their heading, and the cards while shown.
fn push_aside(
    items: &mut Vec<AnyElement>,
    chosen: &mut Option<(usize, String)>,
    props: &NowProps,
    wide: bool,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) {
    if let Some(a) = &props.aside {
        items.push(aside_heading(a, pal, on_action));
        for k in &a.cards {
            if k.selected {
                *chosen = Some((items.len(), k.id.clone()));
            }
            items.push(
                v_flex()
                    .w_full()
                    .px_6()
                    .pt(px(8.))
                    .child(div().w_full().opacity(0.8).child(live_row(
                        LiveRow::Decision(k),
                        wide,
                        pal,
                        on_action,
                    )))
                    .into_any_element(),
            );
        }
        items.push(div().h_6().into_any_element());
    }
}

/// What the list keeps between frames: its scroll, and the selection it last scrolled to.
struct ListScroll {
    handle: ScrollHandle,
    shown: Rc<RefCell<Option<String>>>,
}

fn filters(pills: &[PillProps], on_action: &UiCallback<Action>) -> AnyElement {
    let label = pills
        .iter()
        .find(|p| p.selected)
        .map_or("All statuses", |p| group_label(&p.label));
    let items = pills
        .iter()
        .map(|p| {
            (
                format!("{}   {}", group_label(&p.label), p.count),
                Action::SetSessionsFilter(p.filter),
            )
        })
        .collect();
    parts::menu("session-filter".into(), label, items, true, on_action)
}

fn pane_heading(text: &str, pal: &Palette) -> AnyElement {
    div()
        .pt_3()
        .pb_1()
        .text_size(brand::TEXT_12)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(c(pal.ink))
        .child(text.to_owned())
        .into_any_element()
}

/// The selected session beside the list: its plan, its files, what is saved, and the providers
/// to hand it over to.
fn selected(
    sel: &SelectedProps,
    current: Option<(&CardProps, Group)>,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let open_cb = on_action.clone();
    let open_id = sel.session.clone();
    v_flex()
        .id("selected-pane")
        .test_support()
        .role(Role::Region)
        .aria_label(SharedString::from(format!("Selected: {}", sel.title)))
        .w(px(384.))
        .flex_none()
        .h_full()
        .overflow_y_scroll()
        .px_5()
        .py_5()
        .gap(px(2.))
        .border_l_1()
        .border_color(c(pal.line))
        .bg(c(pal.surface))
        .child(
            div()
                .id("selected-open")
                .pt_1()
                .text_size(px(20.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(c(pal.ink))
                .cursor_pointer()
                .hover(|st| st.underline())
                .on_click(move |_, window, cx| {
                    open_cb.emit(Action::OpenWork(open_id.clone()), window, cx)
                })
                .child(sel.title.clone()),
        )
        .child(parts::quiet(sel.meta.clone(), pal).text_color(c(pal.ink_2)))
        .when_some(
            current.filter(|(_, group)| *group != Group::YourTurn),
            |el, (k, _)| el.child(decision(k, true, pal, on_action)),
        )
        .children(
            sel.link
                .as_ref()
                .and_then(|l| links::block(l, pal, on_action))
                .map(|b| div().pt_3().child(b)),
        )
        .child(
            h_flex()
                .py_3()
                .gap_2()
                .items_center()
                .flex_wrap()
                .child(
                    parts::primary(
                        "inspect-open",
                        "Open session",
                        Action::OpenWork(sel.session.clone()),
                        on_action,
                    )
                    .h(px(28.))
                    .px_3(),
                )
                .when(!sel.review.is_empty(), |el| {
                    let items = sel
                        .review
                        .iter()
                        .map(|a| (format!("{}   {}", a.key, a.label), a.action.clone()))
                        .collect();
                    el.child(parts::menu(
                        "inspect-review".into(),
                        "Request review",
                        items,
                        sel.review.iter().all(|a| a.enabled),
                        on_action,
                    ))
                })
                .when_some(
                    current
                        .filter(|(_, group)| *group == Group::YourTurn)
                        .and_then(|(k, _)| k.aside.as_ref()),
                    |el, a| el.child(aside_button(a, true, pal, on_action)),
                ),
        )
        .when_some(sel.review_note.clone(), |el, note| {
            el.child(
                div()
                    .id("pane-review-note")
                    .test_support()
                    .pt_2()
                    .text_size(brand::TEXT_12)
                    .text_color(c(pal.ink_2))
                    .child(note),
            )
        })
        .child(div().h(px(1.)).bg(c(pal.line)))
        .child(
            h_flex()
                .pt_3()
                .gap_2()
                .items_center()
                .child(
                    div()
                        .text_size(brand::TEXT_12)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c(pal.ink))
                        .child("Plan"),
                )
                .when_some(sel.plan_state.clone(), |el, st| {
                    el.child(
                        div()
                            .text_size(px(11.))
                            .text_color(c(pal.signal(sel.plan_tone).text))
                            .child(st),
                    )
                })
                .when_some(sel.plan_path.clone(), |el, p| {
                    el.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(brand::MONO)
                            .text_size(px(10.))
                            .text_color(c(pal.ink_3))
                            .child(p),
                    )
                }),
        )
        .when(sel.loading && sel.steps.is_empty(), |el| {
            el.child(parts::quiet("Reading the plan…", pal))
        })
        .when(!sel.loading && sel.steps.is_empty(), |el| {
            el.child(parts::quiet("No plan saved for this session yet.", pal))
        })
        .children(sel.steps.iter().map(|st| {
            let (ring, fill, ink) = match st.status.as_str() {
                "done" => (pal.ok, Some(pal.ok), pal.ink_3),
                "in_progress" => (pal.wait, None, pal.ink),
                _ => (pal.line_strong, None, pal.ink_2),
            };
            h_flex()
                .py(px(3.))
                .gap(px(8.))
                .items_center()
                .child(
                    div()
                        .flex_none()
                        .size(px(10.))
                        .rounded_full()
                        .border_1()
                        .border_color(c(ring))
                        .when_some(fill, |el, f| el.bg(c(f))),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(brand::TEXT_12)
                        .text_color(c(ink))
                        .when(st.status == "in_progress", |el| {
                            el.font_weight(FontWeight::MEDIUM)
                        })
                        .child(st.text.clone()),
                )
        }))
        .child(pane_heading(
            &format!("Edited files   {}", sel.files.len()),
            pal,
        ))
        .when(sel.files.is_empty(), |el| {
            el.child(parts::quiet("No file edited yet.", pal))
        })
        .children(sel.files.iter().enumerate().map(|(i, f)| {
            // The counts are a quiet help beside the path: the tones' text colours, a little
            // faded, in the small monospace of the paths.
            let count = |text: &Option<String>, tone: Tone| {
                text.clone().map(|t| {
                    div()
                        .flex_none()
                        .font_family(brand::MONO)
                        .text_size(px(10.))
                        .opacity(0.8)
                        .text_color(c(pal.signal(tone).text))
                        .child(t)
                })
            };
            h_flex()
                .id(("changed-file", i))
                .test_support()
                .role(Role::ListItem)
                .aria_label(SharedString::from(f.spoken.clone()))
                .py(px(2.))
                .gap_2()
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family(brand::MONO)
                        .text_size(px(11.))
                        .text_color(c(pal.ink_2))
                        .child(f.path.clone()),
                )
                .children(count(&f.added, Tone::Ok))
                .children(count(&f.removed, Tone::Stop))
                .when(!f.when.is_empty(), |el| {
                    el.child(
                        div()
                            .flex_none()
                            .text_size(px(11.))
                            .text_color(c(pal.ink_3))
                            .child(f.when.clone()),
                    )
                })
        }))
        .when_some(sel.files_note.clone(), |el, note| {
            el.child(
                div()
                    .pt_1()
                    .text_size(px(11.))
                    .text_color(c(pal.ink_3))
                    .child(note),
            )
        })
        .when(!sel.saved.is_empty(), |el| {
            el.child(pane_heading("What is saved", pal))
        })
        .children(sel.saved.iter().map(|(label, value)| {
            v_flex()
                .py(px(2.))
                .child(
                    div()
                        .text_size(px(10.))
                        .text_color(c(pal.ink_3))
                        .child(label.clone()),
                )
                .child(
                    div()
                        .text_size(brand::TEXT_12)
                        .text_color(c(pal.ink_2))
                        .child(value.clone()),
                )
        }))
        .child(pane_heading("Continue in", pal))
        .child(
            h_flex().flex_wrap().gap_2().children(
                sel.hand_over
                    .iter()
                    .map(|a| answer(a, false, pal, on_action)),
            ),
        )
        .child(
            div()
                .pt_2()
                .text_size(px(11.))
                .text_color(c(pal.ink_3))
                .child(sel.hand_over_note.clone()),
        )
        .children(
            sel.link
                .as_ref()
                .and_then(|l| links::offer(l, pal, on_action))
                .map(|b| h_flex().pt_1().child(b)),
        )
        .into_any_element()
}

/// "2 put aside · Show" at the end of the list, and the cards put aside once shown.
/// "2 put aside · Show": the heading of the cards put aside, which shows or hides them.
fn aside_heading(a: &AsideListProps, pal: &Palette, on_action: &UiCallback<Action>) -> AnyElement {
    let cb = on_action.clone();
    let show = !a.shown;
    v_flex()
        .w_full()
        .px_6()
        .child(
            h_flex()
                .pt_1()
                .gap(px(6.))
                .items_center()
                .text_size(brand::TEXT_12)
                .text_color(c(pal.ink_3))
                .child(a.text.clone())
                .child("·")
                .child(
                    div()
                        .id("aside-toggle")
                        .test_support()
                        .role(Role::Button)
                        .aria_label(SharedString::from(format!("{}, {}", a.text, a.toggle)))
                        .text_color(c(pal.ink_2))
                        .font_weight(FontWeight::MEDIUM)
                        .cursor_pointer()
                        .hover(|st| st.underline().text_color(c(pal.ink)))
                        .on_click(move |_, window, cx| cb.emit(Action::ShowAside(show), window, cx))
                        .child(a.toggle.clone()),
                ),
        )
        .into_any_element()
}

/// Whether the person is at the line at the bottom, and what the model was told about it.
struct UndoHeld {
    focus: FocusHandle,
    pointed: bool,
    /// The line it was told of: that one waits.
    told: Option<String>,
}

/// What the last answer from a card or a change of a plan did, with [Undo], at the bottom of the
/// screen. It waits while the person points at it or has the focus in it, and Escape in it closes
/// it.
pub(crate) fn undo_line(
    u: &UndoLineProps,
    pal: &Palette,
    on_action: &UiCallback<Action>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let kept = window.use_keyed_state("undo-line-held", cx, |_, cx| UndoHeld {
        focus: cx.focus_handle(),
        pointed: false,
        told: None,
    });
    let focus = kept.read(cx).focus.clone();
    let held = kept.read(cx).pointed || focus.contains_focused(window, cx);
    let line = held.then(|| u.text.clone());
    if kept.read(cx).told != line {
        kept.update(cx, |k, _| k.told = line);
        let cb = on_action.clone();
        window.defer(cx, move |window, cx| {
            cb.emit(Action::PointUndoLine(held), window, cx)
        });
    }
    let button = |id: &'static str, b: &LineButtonProps, window: &mut Window, cx: &mut App| {
        let (cb, action) = (on_action.clone(), b.action.clone());
        let focus = focus_of(id, window, cx).tab_index(0).tab_stop(true);
        let ring = focus.is_focused(window) && window.last_input_was_keyboard();
        div()
            .id(id)
            .test_support()
            .track_focus(&focus)
            .role(Role::Button)
            .aria_label(SharedString::from(b.label.clone()))
            .flex_none()
            .rounded(brand::RADIUS_CONTROL)
            .border_1()
            .border_color(c(pal.on_ink).opacity(if ring { 1. } else { 0. }))
            .cursor_pointer()
            .on_click(move |_, window, cx| cb.emit(action.clone(), window, cx))
    };
    let undo = u.button.as_ref().map(|b| {
        button("undo", b, window, cx)
            .px(px(9.))
            .py(px(3.))
            .text_size(brand::TEXT_13)
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(c(pal.on_ink))
            .hover(|st| st.underline())
            .child(b.label.clone())
    });
    let close = u.close.as_ref().map(|b| {
        button("undo-close", b, window, cx)
            .p(px(5.))
            .ml(px(-6.))
            .mr(px(-3.))
            .hover(|st| st.opacity(0.7))
            .child(UiIcon::on_ink("close", 13.))
    });
    let (escape, pointed) = (on_action.clone(), kept);
    h_flex()
        .id("undo-line")
        .test_support()
        .track_focus(&focus)
        .role(if u.alert { Role::Alert } else { Role::Status })
        .aria_label(SharedString::from(u.text.clone()))
        .on_hover(move |on, _, cx| {
            pointed.update(cx, |k, cx| {
                k.pointed = *on;
                cx.notify();
            })
        })
        .on_key_down(move |ev: &KeyDownEvent, window, cx| {
            match ev.keystroke.key.as_str() {
                "escape" => escape.emit(Action::CloseUndoLine, window, cx),
                // The button's own, not the one that opens the selected session.
                "enter" => {}
                _ => return,
            }
            cx.stop_propagation();
        })
        .flex_none()
        .mx_6()
        .mb_4()
        .px_4()
        .py(px(9.))
        .gap_3()
        .items_center()
        .rounded(brand::RADIUS_PANEL)
        .bg(c(pal.ink))
        .shadow_md()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(brand::TEXT_13)
                .line_height(px(21.))
                .text_color(c(pal.on_ink))
                .child(u.text.clone()),
        )
        .children(undo)
        .children(close)
        .into_any_element()
}

#[hot_ui::hot_ui]
pub fn render_now(
    props: &NowProps,
    pal: &Palette,
    _slots: &mut UiSlots,
    on_action: UiCallback<Action>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let wide = f32::from(window.viewport_size().width) >= WIDE;
    let (items, chosen) = if props.look.loading {
        (vec![parts::loading_rows(4, pal)], None)
    } else if let Some(e) = &props.empty {
        let button = match e.action {
            LiveEmptyAction::Projects => parts::plain(
                "empty-button",
                "Open Projects",
                Action::ShowFiles,
                &on_action,
            ),
            LiveEmptyAction::Connect => parts::primary(
                "empty-button",
                "Connect a provider",
                Action::ShowTools,
                &on_action,
            ),
            LiveEmptyAction::All => parts::plain(
                "empty-button",
                "Show all sessions",
                Action::SetSessionsFilter(Filter::All),
                &on_action,
            ),
            LiveEmptyAction::Everyone => parts::plain(
                "show-everyone",
                "Show everyone",
                Action::FilterPerson(None),
                &on_action,
            ),
        };
        let icon = if e.action == LiveEmptyAction::Connect {
            "providers"
        } else {
            "sessions"
        };
        let mut items = vec![session_empty(icon, &e.title, &e.text, button, pal)];
        let mut chosen = None;
        push_aside(&mut items, &mut chosen, props, wide, pal, &on_action);
        (items, chosen)
    } else {
        list_items(props, wide, pal, &on_action)
    };
    // The model says which card or row is selected; the list scrolls it into view once, when the
    // selection moves to it, and leaves the scroll to the person after that.
    let scroll = window.use_keyed_state("now-list-scroll", cx, |_, _| ListScroll {
        handle: ScrollHandle::new(),
        shown: Rc::default(),
    });
    let (handle, shown) = {
        let s = scroll.read(cx);
        (s.handle.clone(), s.shown.clone())
    };
    let chosen_id = chosen.as_ref().map(|(_, id)| id.clone());
    if *shown.borrow() != chosen_id {
        if let Some((ix, _)) = &chosen {
            handle.scroll_to_item(*ix);
        }
        *shown.borrow_mut() = chosen_id;
    }
    let show_filters = props.pills.first().is_some_and(|p| p.count > 0) || props.aside.is_some();
    let current = props
        .groups
        .iter()
        .find_map(|g| g.cards.iter().find(|k| k.selected).map(|k| (k, g.group)));
    let inspector = wide && !props.inspector_collapsed;
    let cb = on_action.clone();
    let controls = show_filters.then(|| {
        h_flex()
            .gap_2()
            .items_center()
            .when_some(props.person.as_ref(), |el, person| {
                el.child(parts::quiet(person.clone(), pal))
                    .child(parts::ghost(
                        "show-everyone",
                        "Show everyone",
                        Action::FilterPerson(None),
                        &on_action,
                    ))
            })
            .child(filters(&props.pills, &on_action))
            .when(wide, |el| {
                el.child(
                    parts::segment("sessions-inspector", "Inspector", inspector, pal)
                        .icon(gpui_kit::component::IconName::PanelRight)
                        .h(px(28.))
                        .border_1()
                        .border_color(c(pal.line))
                        .when(inspector, |b| {
                            b.bg(c(pal.wait_wash)).text_color(c(pal.wait_text))
                        })
                        .on_click(move |_, window, cx| {
                            cb.emit(Action::ToggleInspector, window, cx)
                        }),
                )
            })
            .into_any_element()
    });
    let main = v_flex()
        .flex_1()
        .min_w_0()
        .h_full()
        .when_some(props.files_need.clone(), |el, text| {
            el.child(
                h_flex()
                    .px_6()
                    .pb_2()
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
            el.child(
                div()
                    .px_6()
                    .pb_2()
                    .child(grade_question(g, pal, &on_action)),
            )
        })
        .children(parts::look_line(&props.look, pal).map(|l| div().px_6().pb_2().child(l)))
        .child(
            div()
                .id("now-list")
                .test_support()
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&handle)
                .children(items),
        )
        .when_some(
            props
                .selected
                .as_ref()
                .filter(|_| wide && props.inspector_collapsed)
                .and_then(|s| s.review_note.as_ref()),
            |el, note| el.child(parts::banner("review-error", note, Tone::Stop, pal)),
        )
        .when_some(current.filter(|_| !wide), |el, (k, _)| {
            let link = props
                .selected
                .as_ref()
                .filter(|s| k.session.as_ref() == Some(&s.session))
                .and_then(|s| s.link.as_ref())
                .and_then(|l| links::block(l, pal, &on_action));
            el.child(
                div()
                    .id("session-decision")
                    // Room for the question about a link and its answers under the card.
                    .max_h(px(if link.is_some() { 320. } else { 230. }))
                    .overflow_y_scroll()
                    .px_6()
                    .pb_3()
                    .border_t_1()
                    .border_color(c(pal.line))
                    .bg(c(pal.surface))
                    .child(decision(k, false, pal, &on_action))
                    .children(link.map(|b| div().pt_3().child(b))),
            )
        })
        .when_some(props.undo.as_ref(), |el, u| {
            el.child(undo_line(u, pal, &on_action, window, cx))
        });
    let body = h_flex()
        .flex_1()
        .min_h_0()
        .child(main)
        .when(inspector, |el| {
            let pane = if let Some((k, _)) = current.filter(|(k, _)| k.session.is_none()) {
                Some(
                    v_flex()
                        .id("decision-pane")
                        .test_support()
                        .w(px(384.))
                        .flex_none()
                        .h_full()
                        .overflow_y_scroll()
                        .px_5()
                        .py_5()
                        .border_l_1()
                        .border_color(c(pal.line))
                        .bg(c(pal.surface))
                        .child(decision(k, false, pal, &on_action))
                        .into_any_element(),
                )
            } else {
                props
                    .selected
                    .as_ref()
                    .map(|sel| selected(sel, current, pal, &on_action))
            };
            el.children(pane.map(|pane| {
                if props.reduce_motion {
                    pane
                } else {
                    div()
                        .h_full()
                        .flex_none()
                        .child(pane)
                        .with_animation(
                            "inspector-enter",
                            Animation::new(std::time::Duration::from_millis(130)),
                            |el, t| el.opacity(t),
                        )
                        .into_any_element()
                }
            }))
        });
    v_flex()
        .size_full()
        .bg(c(pal.ground))
        .child(sessions_header(
            true,
            (props.live_count, props.history_count),
            controls,
            pal,
            &on_action,
        ))
        .child(body)
        .into_any_element()
}
