//! The Account section of Settings: whether this computer is signed in to the team server, as whom
//! and in which teams, and Sign in, Cancel or Sign out. While a sign-in waits it shows the code
//! and a button that opens the approval page again.

use desktop_model::account::AccountProps;
use desktop_model::props::Action;
use desktop_model::style::Tone;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    AnyElement, FontWeight, IntoElement, ParentElement as _, Role, SharedString, Styled as _,
    TestSupportExt as _, div, prelude::*, px,
};

use crate::brand::{self, Palette, color as c};
use crate::hot_bridge::UiCallback;
use crate::parts;

pub fn account_part(p: &AccountProps, pal: &Palette, on_action: &UiCallback<Action>) -> AnyElement {
    let buttons = h_flex()
        .gap_2()
        .when(p.sign_in, |el| {
            el.child(
                parts::primary("sign-in", "Sign in", Action::SignIn, on_action)
                    .h(px(28.))
                    .px_3(),
            )
        })
        .when(p.cancel, |el| {
            el.child(
                parts::plain("cancel-sign-in", "Cancel", Action::CancelSignIn, on_action)
                    .h(px(28.))
                    .px_3(),
            )
        })
        .when(p.sign_out, |el| {
            el.child(
                parts::plain("sign-out", "Sign out", Action::SignOut, on_action)
                    .h(px(28.))
                    .px_3(),
            )
        });
    v_flex()
        .gap_2()
        .child(parts::title("Account", pal))
        .child(
            v_flex()
                .id("account")
                .test_support()
                .role(Role::Group)
                .aria_label(SharedString::from(format!("Account: {}", p.line)))
                .gap_2()
                .px_4()
                .py_3()
                .rounded(brand::RADIUS_PANEL)
                .bg(c(pal.surface))
                .border_1()
                .border_color(c(pal.line))
                .child(
                    h_flex()
                        .gap_3()
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .font_weight(FontWeight::MEDIUM)
                                .child(p.line.clone()),
                        )
                        .child(buttons),
                )
                .when(p.teams.is_empty(), |el| {
                    el.children(p.lines.iter().map(|l| parts::quiet(l.clone(), pal)))
                })
                .when_some(p.trial.clone(), |el, line| {
                    el.child(trial_line("account-trial", &line, p.trial_ended, pal))
                })
                .when_some(p.code.clone(), |el, code| {
                    el.child(
                        h_flex()
                            .gap_3()
                            .items_center()
                            .child(
                                div()
                                    .id("sign-in-code")
                                    .test_support()
                                    .aria_label(SharedString::from(format!("Code {code}")))
                                    .font_family(brand::MONO)
                                    .text_size(px(22.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .px_3()
                                    .py_1()
                                    .rounded(brand::RADIUS_CONTROL)
                                    .bg(c(pal.surface_2))
                                    .child(code.clone()),
                            )
                            .child(
                                parts::ghost("copy-code", "Copy", Action::Copy(code), on_action)
                                    .h(px(28.))
                                    .px_3(),
                            )
                            .when_some(p.url.clone(), |el, url| {
                                el.child(
                                    parts::ghost(
                                        "open-approval",
                                        "Open the page again",
                                        Action::OpenUrl(url),
                                        on_action,
                                    )
                                    .h(px(28.))
                                    .px_3(),
                                )
                            }),
                    )
                })
                .when_some(p.server.clone(), |el, server| {
                    el.child(parts::quiet(format!("Team server: {server}"), pal))
                }),
        )
        .when_some(p.failed.clone(), |el, why| {
            el.child(parts::banner("account-failed", &why, Tone::Stop, pal))
        })
        .into_any_element()
}

/// The line of the trial: quiet while days are left, a warning once it ended.
pub(crate) fn trial_line(id: &str, line: &str, ended: bool, pal: &Palette) -> AnyElement {
    if ended {
        return parts::banner(id, line, Tone::Warn, pal);
    }
    div()
        .id(SharedString::from(id.to_owned()))
        .test_support()
        .role(Role::Status)
        .aria_label(SharedString::from(line.to_owned()))
        .text_size(brand::TEXT_12)
        .text_color(c(pal.ink_2))
        .child(line.to_owned())
        .into_any_element()
}
