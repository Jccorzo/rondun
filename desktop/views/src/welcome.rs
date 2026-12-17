//! Guided 4-step first-open onboarding:
//! 1. Sign in with GitHub (auto-creates a personal workspace) or continue locally
//! 2. Connect coding providers (icon-first cards with review before touching files)
//! 3. Add a git repository or plain folder (UI picker + inline relation strip + CLI toggle)
//! 4. Interactive handover preview — experience the core value before entering the app.

use desktop_model::app::{DemoPhase, OnboardingStep};
use desktop_model::props::{Action, LaneProps, WelcomeProps};
use desktop_model::style::Tone;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, FontWeight, IntoElement, ParentElement as _, Role, SharedString, Styled as _,
    TestSupportExt as _, Window, div, prelude::*, px,
};

use crate::brand::{self, Palette, color as c};
use crate::hot_bridge::{UiCallback, UiSlots};
use crate::widgets::{Lane, Logo, ProviderAvatar, ProviderIcon, UiIcon};
use crate::{parts, shell};

fn stepper(current: OnboardingStep, pal: &Palette, on_action: &UiCallback<Action>) -> AnyElement {
    let steps = [
        (OnboardingStep::SignIn, "1", "Account"),
        (OnboardingStep::Providers, "2", "Providers"),
        (OnboardingStep::LinkRepo, "3", "Add repo"),
        (OnboardingStep::TryIt, "4", "Try it"),
    ];
    let rank = |s: OnboardingStep| match s {
        OnboardingStep::SignIn => 0,
        OnboardingStep::Providers => 1,
        OnboardingStep::LinkRepo => 2,
        OnboardingStep::TryIt => 3,
    };
    let cur = rank(current);
    h_flex()
        .w_full()
        .px_6()
        .py_3()
        .bg(c(pal.surface))
        .border_b_1()
        .border_color(c(pal.line))
        .items_center()
        .justify_between()
        .child(
            h_flex()
                .gap_4()
                .items_center()
                .children(steps.into_iter().map(|(step, num, label)| {
                    let r = rank(step);
                    let active = r == cur;
                    let done = r < cur;
                    let cb = on_action.clone();
                    let ok = pal.signal(Tone::Ok);
                    h_flex()
                        .id(SharedString::from(format!("ob-step-{num}")))
                        .gap_2()
                        .items_center()
                        .cursor_pointer()
                        .on_click(move |_, window, cx| {
                            cb.emit(Action::SetOnboardingStep(step), window, cx)
                        })
                        .child(
                            div()
                                .size(px(20.))
                                .rounded_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(11.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .bg(c(if active {
                                    pal.ink
                                } else if done {
                                    ok.wash
                                } else {
                                    pal.surface_2
                                }))
                                .text_color(c(if active {
                                    pal.on_ink
                                } else if done {
                                    ok.text
                                } else {
                                    pal.ink_3
                                }))
                                .child(if done { "✓" } else { num }),
                        )
                        .child(
                            div()
                                .text_size(brand::TEXT_12)
                                .font_weight(if active {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .text_color(c(if active { pal.ink } else { pal.ink_2 }))
                                .child(label),
                        )
                })),
        )
        .child(parts::ghost(
            "ob-skip-all",
            "Skip setup",
            Action::FinishOnboarding,
            on_action,
        ))
        .into_any_element()
}

fn step_sign_in(props: &WelcomeProps, pal: &Palette, on_action: &UiCallback<Action>) -> AnyElement {
    let demo = LaneProps {
        tone: Tone::Ink,
        head: 0.52,
        dashed: false,
        joint: true,
        pulse: false,
    };
    let signed_in = props.account.person_name.is_some();
    v_flex()
        .max_w(px(620.))
        .mx_auto()
        .px_6()
        .py_6()
        .gap_5()
        .child(
            v_flex()
                .gap_2()
                .child(
                    div()
                        .text_size(px(20.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c(pal.ink))
                        .child(props.title.clone()),
                )
                .child(parts::body(props.lead.clone(), pal).text_color(c(pal.ink_2))),
        )
        // Visual handover card with official provider icons
        .child(
            v_flex()
                .gap_3()
                .p_4()
                .rounded(brand::RADIUS_PANEL)
                .bg(c(pal.surface))
                .child(
                    h_flex()
                        .gap_3()
                        .items_center()
                        .child(ProviderAvatar::new("claude-code", 30., Some(Tone::Stop), false))
                        .child(div().flex_1().child(Lane::new("welcome-lane", demo, true, 0.92)))
                        .child(ProviderAvatar::new("antigravity", 30., Some(Tone::Ok), false)),
                )
                .child(parts::quiet(props.caption.clone(), pal)),
        )
        // Auth-first sign-in card
        .child(
            v_flex()
                .gap_3()
                .p_4()
                .rounded(brand::RADIUS_PANEL)
                .bg(c(pal.surface))
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_1()
                                .child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(c(pal.ink))
                                        .child(if signed_in {
                                            props.account.line.clone()
                                        } else {
                                            "Sign in with GitHub".into()
                                        }),
                                )
                                .child(parts::quiet(
                                    if signed_in {
                                        "Your personal workspace is ready. Continue to connect your providers."
                                    } else {
                                        "Creates your personal workspace automatically and lets you sync projects or invite a team."
                                    },
                                    pal,
                                )),
                        )
                        .child(div().flex_none().child(if signed_in {
                            parts::primary(
                                "ob-next-providers",
                                "Continue to Providers →",
                                Action::SetOnboardingStep(OnboardingStep::Providers),
                                on_action,
                            )
                            .into_any_element()
                        } else if props.account.cancel {
                            parts::plain(
                                "ob-cancel-signin",
                                "Cancel",
                                Action::CancelSignIn,
                                on_action,
                            )
                            .into_any_element()
                        } else {
                            parts::primary(
                                "ob-sign-in",
                                "Sign in with GitHub",
                                Action::SignIn,
                                on_action,
                            )
                            .into_any_element()
                        })),
                )
                .when_some(props.account.trial.clone(), |el, line| {
                    el.child(crate::account::trial_line(
                        "ob-trial",
                        &line,
                        props.account.trial_ended,
                        pal,
                    ))
                })
                .when_some(props.new_repositories.clone(), |el, n| {
                    el.child(
                        h_flex()
                            .gap_3()
                            .items_center()
                            .flex_wrap()
                            .child(parts::quiet(crate::settings::NEW_REPOSITORIES, pal))
                            .child(crate::settings::new_repositories(
                                "ob-new-repositories",
                                &n,
                                pal,
                                on_action,
                            )),
                    )
                })
                .when_some(props.account.code.clone(), |el, code| {
                    el.child(
                        h_flex()
                            .gap_3()
                            .items_center()
                            .child(
                                div()
                                    .id("ob-signin-code")
                                    .font_family(brand::MONO)
                                    .text_size(px(20.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .px_3()
                                    .py_1()
                                    .rounded(brand::RADIUS_CONTROL)
                                    .bg(c(pal.surface_2))
                                    .child(code.clone()),
                            )
                            .child(parts::ghost("ob-copy-code", "Copy", Action::Copy(code), on_action))
                            .when_some(props.account.url.clone(), |el, url| {
                                el.child(parts::ghost(
                                    "ob-open-url",
                                    "Open GitHub page",
                                    Action::OpenUrl(url),
                                    on_action,
                                ))
                            }),
                    )
                })
                .when_some(props.account.failed.clone(), |el, why| {
                    el.child(parts::banner("ob-signin-failed", &why, Tone::Stop, pal))
                }),
        )
        // Local-only skip option
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .child(parts::quiet(
                    "Prefer to keep everything on this machine without signing in?",
                    pal,
                ))
                .child(parts::ghost(
                    "ob-local-only",
                    "Continue locally on this Mac →",
                    Action::ChooseLocalOnly,
                    on_action,
                )),
        )
        // Concise 3 promises
        .child(
            h_flex()
                .gap_4()
                .pt_2()
                .border_t_1()
                .border_color(c(pal.line))
                .children(props.promises.iter().map(|(head, text)| {
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .child(
                            div()
                                .text_size(brand::TEXT_12)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(c(pal.ink))
                                .child(head.clone()),
                        )
                        .child(parts::quiet(text.clone(), pal))
                })),
        )
        .into_any_element()
}

fn step_providers(
    props: &WelcomeProps,
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    v_flex()
        .max_w(px(640.))
        .mx_auto()
        .px_6()
        .py_6()
        .gap_4()
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .child(
                    v_flex()
                        .gap_1()
                        .child(parts::title("Connect your coding providers", pal))
                        .child(parts::quiet(
                            "Connect at least one provider so rondun can save turns and hand work off. You review every file before anything changes.",
                            pal,
                        )),
                )
                .child(parts::plain(
                    "ob-look-again",
                    "Look again",
                    Action::LookForTools,
                    on_action,
                )),
        )
        .child(v_flex().gap_2().children(props.providers.iter().map(|t| {
            let s = pal.signal(t.tone);
            let btn: AnyElement = if t.can_connect {
                parts::primary(
                    SharedString::from(format!("ob-connect-{}", t.word)),
                    "Connect…",
                    Action::Connect(t.word.clone()),
                    on_action,
                )
                .into_any_element()
            } else if t.can_disconnect {
                parts::plain(
                    SharedString::from(format!("ob-disconnect-{}", t.word)),
                    "Disconnect…",
                    Action::Disconnect(t.word.clone()),
                    on_action,
                )
                .into_any_element()
            } else {
                parts::plain(
                    SharedString::from(format!("ob-connect-{}", t.word)),
                    "Not installed",
                    Action::Connect(t.word.clone()),
                    on_action,
                )
                .disabled(true)
                .into_any_element()
            };
            h_flex()
                .id(SharedString::from(format!("ob-prov-{}", t.word)))
                .test_support()
                .role(Role::Group)
                .aria_label(SharedString::from(format!("{}: {}", t.name, t.connection)))
                .px_4()
                .py_3()
                .gap_3()
                .items_center()
                .rounded(brand::RADIUS_PANEL)
                .bg(c(pal.surface))
                .child(ProviderAvatar::card(t.word.clone(), !t.found))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(
                                    div()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(c(pal.ink))
                                        .child(t.name.clone()),
                                )
                                .child(
                                    h_flex()
                                        .gap(px(5.))
                                        .items_center()
                                        .px(px(6.))
                                        .h(px(20.))
                                        .rounded(brand::RADIUS_CONTROL)
                                        .bg(c(s.wash))
                                        .text_color(c(s.text))
                                        .text_size(px(11.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .child(div().size(px(6.)).rounded_full().bg(c(s.mark)))
                                        .child(t.connection.clone()),
                                ),
                        )
                        .when(!t.reports.is_empty(), |el| {
                            el.child(parts::quiet(t.reports.clone(), pal).truncate())
                        }),
                )
                .child(btn)
        })))
        .child(
            h_flex()
                .pt_2()
                .items_center()
                .justify_between()
                .child(parts::ghost(
                    "ob-back-signin",
                    "← Back",
                    Action::SetOnboardingStep(OnboardingStep::SignIn),
                    on_action,
                ))
                .child(parts::primary(
                    "ob-next-repo",
                    if props.connected_count > 0 {
                        "Continue to Add repo →"
                    } else {
                        "Continue without connecting →"
                    },
                    Action::SetOnboardingStep(OnboardingStep::LinkRepo),
                    on_action,
                )),
        )
        .into_any_element()
}

fn step_link_repo(
    props: &WelcomeProps,
    pal: &Palette,
    slots: &mut UiSlots,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let submit_cb = on_action.clone();
    v_flex()
        .max_w(px(640.))
        .mx_auto()
        .px_6()
        .py_6()
        .gap_4()
        .child(
            v_flex()
                .gap_1()
                .child(parts::title("Link your first repository or folder", pal))
                .child(parts::quiet(
                    "Pick a git repo or any plain folder. rondun pairs it with a Project workspace so every provider shares plans and notes.",
                    pal,
                )),
        )
        .child(shell::add_repo_body(&props.add_repo, pal, slots, on_action))
        .child(
            h_flex()
                .pt_2()
                .items_center()
                .justify_between()
                .child(parts::ghost(
                    "ob-back-providers",
                    "← Back",
                    Action::SetOnboardingStep(OnboardingStep::Providers),
                    on_action,
                ))
                .child(
                    h_flex()
                        .gap_2()
                        .child(parts::ghost(
                            "ob-skip-repo",
                            "Skip for now",
                            Action::SetOnboardingStep(OnboardingStep::TryIt),
                            on_action,
                        ))
                        .child(
                            Button::new("ob-submit-repo")
                                .primary()
                                .small()
                                .label("Link & continue →")
                                .loading(props.add_repo.busy)
                                .disabled(!props.add_repo.can_submit)
                                .on_click(move |_, window, cx| {
                                    submit_cb.emit(Action::SubmitAddRepo, window, cx)
                                }),
                        ),
                ),
        )
        .into_any_element()
}

fn step_try_it(props: &WelcomeProps, pal: &Palette, on_action: &UiCallback<Action>) -> AnyElement {
    let (lane, then_live, caption) = match props.demo_phase {
        DemoPhase::Working => (
            LaneProps {
                tone: Tone::Ok,
                head: 0.45,
                dashed: false,
                joint: false,
                pulse: true,
            },
            0.0,
            "Claude Code is implementing checkout webhooks (step 3 of 5). Every turn is saved automatically.",
        ),
        DemoPhase::Stopped => (
            LaneProps {
                tone: Tone::Stop,
                head: 0.55,
                dashed: false,
                joint: false,
                pulse: false,
            },
            0.0,
            "Claude Code hit its usage limit. Uncommitted code, plan progress, and last command are preserved.",
        ),
        DemoPhase::Continued => (
            LaneProps {
                tone: Tone::Ink,
                head: 0.55,
                dashed: false,
                joint: true,
                pulse: false,
            },
            0.92,
            "Antigravity picked up at step 4 of 5 with the exact diff and plan. Zero copy-paste.",
        ),
    };
    let ok = pal.signal(Tone::Ok);
    v_flex()
        .max_w(px(640.))
        .mx_auto()
        .px_6()
        .py_6()
        .gap_5()
        .child(
            v_flex()
                .gap_1()
                .child(parts::title("See how a handover works", pal))
                .child(parts::quiet(
                    "Try a 2-click preview of what happens when a provider hits its limit.",
                    pal,
                )),
        )
        .child(
            v_flex()
                .gap_4()
                .p_4()
                .rounded(brand::RADIUS_PANEL)
                .bg(c(pal.surface))
                .child(
                    h_flex()
                        .gap_3()
                        .items_center()
                        .child(if props.demo_phase == DemoPhase::Continued {
                            h_flex()
                                .gap_1()
                                .items_center()
                                .child(ProviderIcon::new("claude-code", 16.))
                                .child(UiIcon::muted("arrow-right", 12.))
                                .child(ProviderIcon::new("antigravity", 16.))
                                .into_any_element()
                        } else {
                            ProviderAvatar::new(
                                "claude-code",
                                30.,
                                Some(if props.demo_phase == DemoPhase::Stopped {
                                    Tone::Stop
                                } else {
                                    Tone::Ok
                                }),
                                props.demo_phase == DemoPhase::Working,
                            )
                            .into_any_element()
                        })
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(c(pal.ink))
                                        .child("Checkout webhook retries · shop"),
                                )
                                .child(parts::quiet(caption, pal)),
                        ),
                )
                .child(Lane::new("ob-try-lane", lane, true, then_live))
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(match props.demo_phase {
                            DemoPhase::Working => parts::primary(
                                "ob-demo-stop",
                                "1. Simulate limit hit",
                                Action::SetDemoPhase(DemoPhase::Stopped),
                                on_action,
                            )
                            .into_any_element(),
                            DemoPhase::Stopped => parts::primary(
                                "ob-demo-continue",
                                "2. Continue in Antigravity",
                                Action::SetDemoPhase(DemoPhase::Continued),
                                on_action,
                            )
                            .into_any_element(),
                            DemoPhase::Continued => h_flex()
                                .gap_2()
                                .items_center()
                                .child(
                                    div()
                                        .px_2()
                                        .py_1()
                                        .rounded(brand::RADIUS_CONTROL)
                                        .bg(c(ok.wash))
                                        .text_color(c(ok.text))
                                        .text_size(brand::TEXT_12)
                                        .font_weight(FontWeight::MEDIUM)
                                        .child("Handed over cleanly"),
                                )
                                .child(parts::ghost(
                                    "ob-demo-reset",
                                    "Replay",
                                    Action::SetDemoPhase(DemoPhase::Working),
                                    on_action,
                                ))
                                .into_any_element(),
                        }),
                ),
        )
        .child(
            h_flex()
                .pt_2()
                .items_center()
                .justify_between()
                .child(parts::ghost(
                    "ob-back-repo",
                    "← Back",
                    Action::SetOnboardingStep(OnboardingStep::LinkRepo),
                    on_action,
                ))
                .child(parts::primary(
                    "ob-finish",
                    "Open rondun",
                    Action::FinishOnboarding,
                    on_action,
                )),
        )
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .pt_2()
                .child(Logo::new(14.))
                .child(parts::quiet(
                    "rondun stays in your menu bar so you can check sessions and hand off work anytime.",
                    pal,
                )),
        )
        .into_any_element()
}

#[hot_ui::hot_ui]
pub fn render_welcome(
    props: &WelcomeProps,
    pal: &Palette,
    slots: &mut UiSlots,
    on_action: UiCallback<Action>,
    _window: &mut Window,
    _cx: &mut App,
) -> AnyElement {
    let body: AnyElement = match props.step {
        OnboardingStep::SignIn => step_sign_in(props, pal, &on_action),
        OnboardingStep::Providers => step_providers(props, pal, &on_action),
        OnboardingStep::LinkRepo => step_link_repo(props, pal, slots, &on_action),
        OnboardingStep::TryIt => step_try_it(props, pal, &on_action),
    };
    v_flex()
        .id("welcome")
        .size_full()
        .child(stepper(props.step, pal, &on_action))
        .child(
            div()
                .id("welcome-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(body),
        )
        .into_any_element()
}
