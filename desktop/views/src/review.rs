//! Review: where the hook change goes, the exact lines, the backup, what the hooks do and
//! never do, and how to undo. Nothing is written before the person presses the button.

use desktop_model::props::{Action, ReviewPhase, ReviewProps};
use desktop_model::style::Tone;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, IntoElement, ParentElement as _, Role, SharedString, Styled as _,
    TestSupportExt as _, Window, div, prelude::*, px,
};

use crate::brand::{self, Palette, color as c};
use crate::hot_bridge::{UiCallback, UiSlots};
use crate::parts;
use crate::widgets::ProviderIcon;

#[hot_ui::hot_ui]
pub fn render_review(
    props: &ReviewProps,
    pal: &Palette,
    _slots: &mut UiSlots,
    on_action: UiCallback<Action>,
    _window: &mut Window,
    _cx: &mut App,
) -> AnyElement {
    let loading = props.phase == ReviewPhase::Loading;
    let scopes = v_flex()
        .gap_1()
        .children(props.scopes.iter().enumerate().map(|(i, s)| {
            let cb = on_action.clone();
            let folder = s.folder.clone();
            h_flex()
                .id(("scope", i))
                .test_support()
                .role(Role::RadioButton)
                .aria_label(SharedString::from(s.label.clone()))
                .gap_2()
                .items_center()
                .cursor_pointer()
                .on_click(move |_, window, cx| {
                    cb.emit(Action::SetScope(folder.clone()), window, cx)
                })
                .child(
                    div()
                        .size(px(14.))
                        .flex_none()
                        .rounded_full()
                        .border_1()
                        .border_color(c(pal.line_strong))
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(s.selected, |el| {
                            el.child(div().size(px(6.)).rounded_full().bg(c(pal.ink)))
                        }),
                )
                .child(parts::body(s.label.clone(), pal).flex_1().min_w_0())
        }));
    let diff = div()
        .id("diff")
        .w_full()
        .overflow_x_scroll()
        .py_2()
        .rounded(brand::RADIUS_PANEL)
        .border_1()
        .border_color(c(pal.line))
        .bg(c(pal.surface))
        .font_family(brand::MONO)
        .text_size(brand::TEXT_12)
        .child(v_flex().children(props.lines.iter().map(|l| {
            // Added lines are ink on grey with a plus, never green.
            h_flex()
                .px_3()
                .when(l.changed, |el| el.bg(c(pal.diff)))
                .text_color(if l.changed { c(pal.ink) } else { c(pal.ink_2) })
                .child(div().w(px(16.)).flex_none().child(l.sign.clone()))
                .child(div().whitespace_nowrap().child(l.text.clone()))
        })));
    let body: AnyElement = if loading {
        parts::loading_rows(5, pal)
    } else {
        v_flex()
            .gap_4()
            .when_some(props.message.clone(), |el, m| {
                el.child(parts::banner("review-message", &m, Tone::Stop, pal))
            })
            .when_some(props.fix_command.clone(), |el, cmd| {
                el.child(
                    v_flex()
                        .gap_1()
                        .child(parts::quiet("To give the file back to you, run:", pal))
                        .child(parts::copyable("fix", &cmd, pal, &on_action)),
                )
            })
            .child(
                v_flex()
                    .gap_2()
                    .child(parts::heading("Where", pal))
                    .child(scopes),
            )
            .child(
                v_flex()
                    .gap_2()
                    .child(parts::heading("The file", pal))
                    .child(parts::copyable("file", &props.file, pal, &on_action))
                    .child(diff)
                    .child(parts::quiet(props.backup.clone(), pal)),
            )
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .gap_6()
                    .items_start()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_2()
                            .child(parts::heading("What the hooks do", pal))
                            .child(parts::list(&props.does, "+", pal)),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_2()
                            .child(parts::heading("What they never do", pal))
                            .child(parts::list(&props.never, "–", pal)),
                    ),
            )
            .child(parts::quiet(props.undo.clone(), pal))
            .into_any_element()
    };
    let apply_cb = on_action.clone();
    v_flex()
        .size_full()
        .child(
            div()
                .id("review")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(
                    v_flex()
                        .p_5()
                        .gap_4()
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .when(!props.agent_word.is_empty(), |el| {
                                    el.child(ProviderIcon::new(props.agent_word.clone(), 18.))
                                })
                                .child(parts::title(props.title.clone(), pal)),
                        )
                        .child(body),
                ),
        )
        .child(
            h_flex()
                .px_5()
                .py_3()
                .gap_2()
                .justify_end()
                .bg(c(pal.surface))
                .border_t_1()
                .border_color(c(pal.line))
                .child(parts::ghost(
                    "review-cancel",
                    "Cancel",
                    Action::CancelReview,
                    &on_action,
                ))
                .child(
                    Button::new("review-apply")
                        .primary()
                        .label(props.button.clone())
                        .loading(props.busy)
                        .disabled(!props.may_apply)
                        .on_click(move |_, window, cx| apply_cb.emit(Action::Apply, window, cx)),
                ),
        )
        .into_any_element()
}
