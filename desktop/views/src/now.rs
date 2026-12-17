//! Sessions (Live): four groups, Needs you, Your turn, Working and Quiet. What asks for an
//! answer is a card with its answers; the rest are compact rows. Pills filter the groups, and a
//! wide window shows the selected session beside the list.

use desktop_model::now::Filter;
use desktop_model::props::{Action, NowProps, RowProps};
use desktop_model::sessions::{
    AnswerProps, AsideListProps, BadgeProps, CardProps, LineProps, PillProps, SelectedProps,
    SessionGroupProps, UndoLineProps,
};
use desktop_model::style::Tone;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, FontWeight, IntoElement, ParentElement as _, Role, ScrollHandle, SharedString,
    Styled as _, TestSupportExt as _, Window, div, prelude::*, px,
};
use std::cell::RefCell;
use std::rc::Rc;

use crate::brand::{self, Palette, color as c};
use crate::hot_bridge::{UiCallback, UiSlots};
use crate::parts;
use crate::shell::person_badge;
use crate::widgets::{PlanBar, ProviderAvatar, ProviderIcon, UiIcon};

/// From this window width on, the selected session shows beside the list.
pub const WIDE: f32 = 1120.;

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
        .text_color(c(pal.ink_3))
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
fn answer(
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
fn aside_button(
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

/// A card: a session or a project file that asks for an answer.
fn card(k: &CardProps, wide: bool, pal: &Palette, on_action: &UiCallback<Action>) -> AnyElement {
    let cb = on_action.clone();
    let click = match k.session.as_deref() {
        Some(s) => open_or_select(s, wide),
        None => Action::SelectCard(k.id.clone()),
    };
    v_flex()
        .id(SharedString::from(format!("card-{}", k.id)))
        .test_support()
        .role(Role::Group)
        .aria_label(SharedString::from(k.spoken.clone()))
        .w_full()
        .p(px(14.))
        .gap(px(10.))
        .rounded(brand::RADIUS_CARD)
        .border_1()
        .border_color(c(if k.selected {
            pal.line_strong
        } else {
            pal.line
        }))
        .bg(brand::card_glow(pal, k.tone))
        .cursor_pointer()
        .on_click(move |_, window, cx| cb.emit(click.clone(), window, cx))
        .child(
            h_flex()
                .gap(px(11.))
                .items_start()
                .child(tile(
                    k.agent_word.as_deref(),
                    k.icon.as_deref(),
                    k.badge.as_ref(),
                    30.,
                    pal,
                ))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(brand::TEXT_13)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c(pal.ink))
                                .truncate()
                                .child(k.title.clone()),
                        )
                        .child(meta_line(k.who.as_deref(), &k.meta, pal)),
                )
                .child(status(&k.status, k.tone, pal)),
        )
        .when(!k.text.is_empty(), |el| {
            el.child(
                div()
                    .text_size(brand::TEXT_13)
                    .text_color(c(pal.ink_2))
                    .child(k.text.clone()),
            )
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
        .when(!k.answers.is_empty() || k.aside.is_some(), |el| {
            el.child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .children(k.answers.iter().map(|a| answer(a, k.keys, pal, on_action)))
                    .child(div().flex_1())
                    .children(
                        k.aside
                            .iter()
                            .map(|a| aside_button(a, k.keys, pal, on_action)),
                    ),
            )
        })
        .when_some(k.note.as_ref(), |el, note| {
            el.child(
                div()
                    .id(SharedString::from(format!("card-note-{}", k.id)))
                    .test_support()
                    .text_size(brand::TEXT_12)
                    .text_color(c(pal.ink_2))
                    .child(note.clone()),
            )
        })
        .when_some(k.loop_warning.as_ref(), |el, w| {
            el.child(loop_warning(w, &k.id, pal, on_action))
        })
        .into_any_element()
}

/// A compact row: a session that asks for nothing now.
fn line(l: &LineProps, wide: bool, pal: &Palette, on_action: &UiCallback<Action>) -> AnyElement {
    let cb = on_action.clone();
    let action = open_or_select(&l.session, wide);
    v_flex()
        .w_full()
        .child(
            h_flex()
                .id(SharedString::from(format!("line-{}", l.session)))
                .test_support()
                .role(Role::Button)
                .aria_label(SharedString::from(l.spoken.clone()))
                .w_full()
                .px(px(12.))
                .py(px(9.))
                .gap(px(11.))
                .items_center()
                .rounded(px(12.))
                .border_1()
                .border_color(c(if l.selected {
                    pal.line_strong
                } else {
                    pal.line
                }))
                .bg(c(pal.card))
                .cursor_pointer()
                .hover(|st| st.border_color(c(pal.line_strong)))
                .on_click(move |_, window, cx| cb.emit(action.clone(), window, cx))
                .child(tile(Some(&l.agent_word), None, l.badge.as_ref(), 26., pal))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(1.))
                        .child(
                            div()
                                .text_size(brand::TEXT_13)
                                .font_weight(if l.is_fallback_title {
                                    FontWeight::NORMAL
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .text_color(c(if l.is_fallback_title {
                                    pal.ink_2
                                } else {
                                    pal.ink
                                }))
                                .truncate()
                                .child(l.title.clone()),
                        )
                        .child(meta_line(l.who.as_deref(), &l.meta, pal)),
                )
                .child(status(&l.status, l.tone, pal))
                .child(
                    div()
                        .flex_none()
                        .w(px(44.))
                        .text_right()
                        .text_size(px(11.))
                        .text_color(c(pal.ink_3))
                        .child(l.short_time.clone()),
                ),
        )
        .when_some(l.loop_warning.as_ref(), |el, w| {
            el.child(
                div()
                    .pt_1()
                    .child(loop_warning(w, &l.session, pal, on_action)),
            )
        })
        .into_any_element()
}

/// What a group's heading says under its name.
fn group_note(title: &str) -> Option<&'static str> {
    match title {
        "Your turn" => Some("The agent ended its turn and waits for you."),
        "Their turn" => Some("Stopped or waiting for its own person."),
        "Quiet" => Some("Nothing here asks you for an answer now."),
        _ => None,
    }
}

/// A group's heading: its title, its count and its note.
fn group_heading(g: &SessionGroupProps, pal: &Palette) -> AnyElement {
    h_flex()
        .gap_2()
        .items_center()
        .child(
            div()
                .text_size(brand::TEXT_13)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(c(pal.ink))
                .child(g.title.clone()),
        )
        .child(
            div()
                .text_size(brand::TEXT_12)
                .text_color(c(pal.ink_3))
                .child(g.count.to_string()),
        )
        .when_some(group_note(&g.title), |el, n| {
            el.child(div().text_size(px(11.)).text_color(c(pal.ink_3)).child(n))
        })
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
    // The spacing of a column of groups (gap 3) whose items are 8 apart under a heading.
    let item = |el: AnyElement| {
        v_flex()
            .w_full()
            .px_6()
            .pt(px(8.))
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
            items.push(item(card(k, wide, pal, on_action)));
        }
        for l in &g.lines {
            if l.selected {
                chosen = Some((items.len(), l.session.clone()));
            }
            items.push(item(line(l, wide, pal, on_action)));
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
                    .child(
                        div()
                            .w_full()
                            .opacity(0.8)
                            .child(card(k, wide, pal, on_action)),
                    )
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

fn pill(p: &PillProps, pal: &Palette, on_action: &UiCallback<Action>) -> AnyElement {
    let cb = on_action.clone();
    let f: Filter = p.filter;
    h_flex()
        .id(SharedString::from(format!("pill-{}", p.label)))
        .test_support()
        .role(Role::Tab)
        .aria_label(SharedString::from(format!("{}, {}", p.label, p.count)))
        .h(px(28.))
        .px(px(12.))
        .gap(px(6.))
        .items_center()
        .rounded_full()
        .cursor_pointer()
        .text_size(brand::TEXT_12)
        .font_weight(FontWeight::MEDIUM)
        .map(|el| {
            if p.selected {
                el.bg(c(pal.ink)).text_color(c(pal.on_ink))
            } else {
                el.border_1()
                    .border_color(c(pal.line))
                    .text_color(c(pal.ink_2))
                    .hover(|st| st.bg(c(pal.surface_2)))
            }
        })
        .on_click(move |_, window, cx| cb.emit(Action::SetSessionsFilter(f), window, cx))
        .child(p.label.clone())
        .child(
            div()
                .text_color(c(if p.selected { pal.on_ink } else { pal.ink_3 }))
                .opacity(if p.selected { 0.7 } else { 1.0 })
                .child(p.count.to_string()),
        )
        .into_any_element()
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
fn selected(sel: &SelectedProps, pal: &Palette, on_action: &UiCallback<Action>) -> AnyElement {
    let open_cb = on_action.clone();
    let open_id = sel.session.clone();
    v_flex()
        .id("selected-pane")
        .test_support()
        .role(Role::Region)
        .aria_label(SharedString::from(format!("Selected: {}", sel.title)))
        .w(px(320.))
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
                .text_size(px(10.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(c(pal.ink_3))
                .child("SELECTED"),
        )
        .child(
            div()
                .id("selected-open")
                .pt_1()
                .text_size(brand::TEXT_15)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(c(pal.ink))
                .cursor_pointer()
                .hover(|st| st.underline())
                .on_click(move |_, window, cx| {
                    open_cb.emit(Action::OpenWork(open_id.clone()), window, cx)
                })
                .child(sel.title.clone()),
        )
        .child(parts::quiet(sel.meta.clone(), pal).text_color(c(pal.ink_3)))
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
        .child(pane_heading("Files", pal))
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
        .child(pane_heading("What is saved", pal))
        .when(sel.saved.is_empty(), |el| {
            el.child(parts::quiet("Nothing saved yet.", pal))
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
        .child(pane_heading("Hand over to", pal))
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
        .when(!sel.review.is_empty(), |el| {
            el.child(pane_heading("Review", pal)).child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .children(sel.review.iter().map(|a| answer(a, true, pal, on_action))),
            )
        })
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

/// What the last answer from a card did, with [Undo], at the bottom of the screen.
pub(crate) fn undo_line(
    u: &UndoLineProps,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let cb = on_action.clone();
    h_flex()
        .id("undo-line")
        .test_support()
        .role(Role::Status)
        .aria_label(SharedString::from(u.text.clone()))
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
                .truncate()
                .text_size(brand::TEXT_13)
                .text_color(c(pal.on_ink))
                .child(u.text.clone()),
        )
        .child(
            div()
                .id("undo")
                .test_support()
                .role(Role::Button)
                .aria_label(SharedString::from(u.button.clone()))
                .flex_none()
                .px(px(10.))
                .py(px(4.))
                .rounded(px(6.))
                .text_size(brand::TEXT_13)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(c(pal.on_ink))
                .cursor_pointer()
                .hover(|st| st.underline())
                .on_click(move |_, window, cx| cb.emit(Action::Undo, window, cx))
                .child(u.button.clone()),
        )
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
    let (items, chosen) = if props.look.loading {
        (vec![parts::loading_rows(4, pal)], None)
    } else if let Some(e) = &props.empty {
        let mut items = vec![parts::empty(e, empty_action, pal, &on_action)];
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
    let everyone_cb = on_action.clone();
    let main = v_flex()
        .flex_1()
        .min_w_0()
        .h_full()
        .child(
            v_flex()
                .px_6()
                .pt_5()
                .pb_3()
                .gap_3()
                .child(
                    h_flex()
                        .gap_3()
                        .items_end()
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(34.))
                                .line_height(px(38.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c(pal.ink))
                                .child("Sessions"),
                        )
                        .child(
                            div()
                                .pb(px(5.))
                                .min_w_0()
                                .truncate()
                                .text_size(brand::TEXT_12)
                                .text_color(c(pal.ink_2))
                                .child(props.summary.clone()),
                        )
                        .when(props.person.is_some(), |el| {
                            el.child(
                                div()
                                    .id("show-everyone")
                                    .test_support()
                                    .role(Role::Button)
                                    .aria_label("Show everyone")
                                    .flex_none()
                                    .mb(px(3.))
                                    .px(px(8.))
                                    .py(px(2.))
                                    .rounded_full()
                                    .border_1()
                                    .border_color(c(pal.line_strong))
                                    .text_size(px(11.))
                                    .text_color(c(pal.ink))
                                    .cursor_pointer()
                                    .hover(|st| st.bg(c(pal.surface_2)))
                                    .on_click(move |_, window, cx| {
                                        everyone_cb.emit(Action::FilterPerson(None), window, cx)
                                    })
                                    .child("Show everyone"),
                            )
                        })
                        .child(div().flex_1())
                        .child(div().pb(px(2.)).child(sessions_tabs(
                            true,
                            props.live_count,
                            props.history_count,
                            pal,
                            &on_action,
                        )))
                        .child(div().pb(px(2.)).child(parts::plain(
                            "sessions-new-plan",
                            "+ New plan",
                            Action::OpenNewPlan(None, None),
                            &on_action,
                        ))),
                )
                .child(
                    h_flex()
                        .flex_wrap()
                        .gap(px(6.))
                        .children(props.pills.iter().map(|p| pill(p, pal, &on_action))),
                ),
        )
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
        .when_some(props.undo.as_ref(), |el, u| {
            el.child(undo_line(u, pal, &on_action))
        });
    h_flex()
        .size_full()
        .bg(c(pal.ground))
        .child(main)
        .when(wide, |el| {
            el.children(
                props
                    .selected
                    .as_ref()
                    .map(|sel| selected(sel, pal, &on_action)),
            )
        })
        .into_any_element()
}
