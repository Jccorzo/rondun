//! People: a team's members and open invitations, and inviting someone by email or with a link.
//! Every button is one the team server listed; a refused one is drawn off with the server's
//! reason under it.

use desktop_model::people::{ButtonProps, InvitationRowProps, MemberRowProps, PeopleProps};
use desktop_model::props::Action;
use desktop_model::style::Tone;
use gpui_kit::component::button::Button;
use gpui_kit::component::{Disableable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, FontWeight, IntoElement, ParentElement as _, Role, SharedString, Styled as _,
    TestSupportExt as _, Window, div, prelude::*, px,
};

use crate::brand::{self, Palette, color as c};
use crate::hot_bridge::{UiCallback, UiSlots};
use crate::parts;

/// A button the server may refuse; why it is off goes under it, where it can be read.
fn gated(
    id: impl Into<SharedString>,
    b: &ButtonProps,
    primary: bool,
    action: Action,
    on_action: &UiCallback<Action>,
) -> Button {
    let id: SharedString = id.into();
    let button = if primary {
        parts::primary(id, b.label.clone(), action, on_action)
    } else {
        parts::plain(id, b.label.clone(), action, on_action)
    };
    styled(button).disabled(!b.enabled)
}

fn styled(button: Button) -> Button {
    button
        .flex_none()
        .h(px(30.))
        .px(px(12.))
        .rounded(px(8.))
        .text_size(brand::TEXT_12)
        .font_weight(FontWeight::MEDIUM)
}

/// A small label in a pill.
fn pill(text: &str, pal: &Palette) -> AnyElement {
    div()
        .flex_none()
        .px(px(6.))
        .py(px(2.))
        .rounded(brand::RADIUS_CONTROL)
        .bg(c(pal.surface_2))
        .text_size(brand::TEXT_12)
        .text_color(c(pal.ink_2))
        .child(text.to_owned())
        .into_any_element()
}

/// A dot and a word in a signal's colours: the state of an invitation's email.
fn mail(text: &str, tone: Tone, pal: &Palette) -> AnyElement {
    let s = pal.signal(tone);
    h_flex()
        .flex_none()
        .gap(px(5.))
        .items_center()
        .text_size(px(11.))
        .text_color(c(s.text))
        .child(div().size(px(6.)).rounded_full().bg(c(s.mark)))
        .child(text.to_owned())
        .into_any_element()
}

fn section(title: &str, count: usize, pal: &Palette, body: impl IntoElement) -> AnyElement {
    v_flex()
        .w_full()
        .flex_none()
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .pb_2()
                .child(parts::title(title.to_owned(), pal))
                .child(parts::quiet(count.to_string(), pal)),
        )
        .child(body)
        .into_any_element()
}

/// Quiet words a screen reader reads too.
fn said_quietly(id: SharedString, text: String, pal: &Palette) -> AnyElement {
    parts::quiet(text.clone(), pal)
        .id(id)
        .test_support()
        .role(Role::Status)
        .aria_label(SharedString::from(text))
        .into_any_element()
}

/// The reasons of refused buttons, once each, under the buttons they belong to; not one said
/// already (`skip`): by the banner above, or once for every invitation.
fn reasons(id: &str, buttons: &[&ButtonProps], skip: &[&str], pal: &Palette) -> Option<AnyElement> {
    let mut lines: Vec<String> = Vec::new();
    for b in buttons {
        if let Some(r) = &b.reason
            && !lines.contains(r)
            && !skip.contains(&r.as_str())
        {
            lines.push(r.clone());
        }
    }
    (!lines.is_empty()).then(|| {
        v_flex()
            .gap_1()
            .children(
                lines
                    .into_iter()
                    .enumerate()
                    .map(|(i, l)| said_quietly(format!("{id}-why-{i}").into(), l, pal)),
            )
            .into_any_element()
    })
}

fn can_invite(props: &PeopleProps) -> bool {
    props.link.enabled || props.by_email.as_ref().is_some_and(|f| f.send.enabled)
}

fn invite_card(
    props: &PeopleProps,
    pal: &Palette,
    slots: &mut UiSlots,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let roles = parts::segments(pal).children(props.roles.iter().map(|(value, label)| {
        let cb = on_action.clone();
        let v = value.clone();
        parts::segment(
            SharedString::from(format!("people-role-{value}")),
            label.clone(),
            &props.role == value,
            pal,
        )
        .disabled(!can_invite(props))
        .on_click(move |_, window, cx| cb.emit(Action::SetPeopleRole(v.clone()), window, cx))
    }));
    let role_line = h_flex()
        .gap_2()
        .items_center()
        .child(parts::body("Invite as", pal).font_weight(FontWeight::MEDIUM))
        .child(roles);
    let by_email = props.by_email.as_ref().map(|f| {
        let input = slots.try_take("people-email").unwrap_or_else(|| {
            let empty = f.email.is_empty();
            div()
                .w_full()
                .h(px(32.))
                .px_2()
                .flex()
                .items_center()
                .rounded(brand::RADIUS_CONTROL)
                .border_1()
                .border_color(c(pal.line_strong))
                .bg(c(pal.ground))
                .text_size(brand::TEXT_12)
                .text_color(c(if empty { pal.ink_3 } else { pal.ink }))
                .truncate()
                .child(if empty {
                    "name@example.com".to_owned()
                } else {
                    f.email.clone()
                })
                .into_any_element()
        });
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .items_center()
                    .child(div().flex_1().min_w_0().child(input))
                    .child(gated(
                        "people-invite-email",
                        &f.send,
                        true,
                        Action::InviteByEmail,
                        on_action,
                    )),
            )
            .when_some(f.error.clone(), |el, e| {
                el.child(
                    div()
                        .text_size(brand::TEXT_12)
                        .text_color(c(pal.signal(Tone::Stop).text))
                        .child(e),
                )
            })
    });
    let role = props
        .roles
        .iter()
        .find(|(v, _)| v == &props.role)
        .map_or(props.role.as_str(), |(_, label)| label);
    let link_line = h_flex()
        .gap_3()
        .items_center()
        .flex_wrap()
        .when(props.by_email.is_some(), |el| {
            el.pt_3().border_t_1().border_color(c(pal.line))
        })
        .child(
            parts::quiet(
                format!("Anyone with this link gets {} access.", role.to_lowercase()),
                pal,
            )
            .flex_1()
            .min_w(px(160.)),
        )
        .child(gated(
            "people-invite-link",
            &props.link,
            props.by_email.is_none(),
            Action::CreateInvitationLink,
            on_action,
        ));
    v_flex()
        .w_full()
        .flex_none()
        .p_5()
        .rounded(brand::RADIUS_PANEL)
        .border_1()
        .border_color(c(pal.line))
        .bg(c(pal.surface))
        .gap_4()
        .child(role_line)
        .when_some(by_email, |el, f| el.child(f))
        .child(link_line)
        .into_any_element()
}

fn member_row(i: usize, m: &MemberRowProps, pal: &Palette) -> AnyElement {
    let initials: String = m
        .name
        .split_whitespace()
        .take(2)
        .filter_map(|word| word.chars().next())
        .flat_map(char::to_uppercase)
        .collect();
    let (bg, fg) = brand::project_badge_colors(&m.name, pal.dark);
    h_flex()
        .id(("people-member", i))
        .py(px(12.))
        .gap_3()
        .items_center()
        .child(
            div()
                .flex_none()
                .size(px(34.))
                .rounded_full()
                .bg(c(bg))
                .text_color(c(fg))
                .flex()
                .items_center()
                .justify_center()
                .text_size(brand::TEXT_12)
                .font_weight(FontWeight::SEMIBOLD)
                .child(initials),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            parts::body(m.name.clone(), pal)
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM),
                        )
                        .when(m.you, |el| el.child(parts::quiet("(you)", pal).flex_none())),
                )
                .when_some(m.email.clone(), |el, email| {
                    el.child(
                        div()
                            .id(("member-email", i))
                            .test_support()
                            .aria_label(SharedString::from(email.clone()))
                            .text_size(brand::TEXT_12)
                            .text_color(c(pal.ink_2))
                            .truncate()
                            .child(email),
                    )
                }),
        )
        .child(pill(&m.role, pal))
        .into_any_element()
}

fn invitation_row(
    i: usize,
    r: &InvitationRowProps,
    skip: &[&str],
    pal: &Palette,
    on_action: &UiCallback<Action>,
) -> AnyElement {
    let mut buttons: Vec<&ButtonProps> = Vec::new();
    buttons.extend(r.resend.as_ref());
    if let Some(b) = &r.revoke {
        buttons.push(b);
    }
    v_flex()
        .id(("people-invitation", i))
        .py(px(12.))
        .gap_1()
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .min_w_0()
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(brand::TEXT_13)
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(c(pal.ink))
                                        .child(r.who.clone()),
                                )
                                .child(pill(&r.role, pal)),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .flex_wrap()
                                .when_some(r.mail.clone().zip(r.mail_tone), |el, (m, t)| {
                                    el.child(mail(&m, t, pal))
                                })
                                .when_some(r.sent.clone(), |el, sent| {
                                    el.child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(c(pal.ink_3))
                                            .child(sent),
                                    )
                                })
                                .when_some(r.opened.clone(), |el, opened| {
                                    el.child(
                                        div()
                                            .id(SharedString::from(format!(
                                                "people-opened-{}",
                                                r.id
                                            )))
                                            .test_support()
                                            .aria_label(SharedString::from(opened.clone()))
                                            .text_size(px(11.))
                                            .text_color(c(pal.ink_3))
                                            .child(opened),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("people-runs-out-{}", r.id)))
                                .test_support()
                                .aria_label(SharedString::from(r.runs_out.clone()))
                                .text_size(px(11.))
                                .text_color(c(pal.ink_3))
                                .child(r.runs_out.clone()),
                        ),
                )
                .when_some(r.resend.as_ref(), |el, b| {
                    el.child(gated(
                        format!("people-resend-{}", r.id),
                        b,
                        false,
                        Action::ResendInvitation(r.id.clone()),
                        on_action,
                    ))
                })
                .when_some(r.revoke.as_ref(), |el, b| {
                    el.child(gated(
                        format!("people-revoke-{}", r.id),
                        b,
                        false,
                        Action::RevokeInvitation(r.id.clone()),
                        on_action,
                    ))
                }),
        )
        .when_some(
            reasons(&format!("people-invitation-{}", r.id), &buttons, skip, pal),
            |el, why| el.child(div().flex().justify_end().text_right().child(why)),
        )
        .into_any_element()
}

fn list(rows: Vec<AnyElement>, pal: &Palette) -> AnyElement {
    v_flex()
        .w_full()
        .children(
            rows.into_iter()
                .map(|row| div().border_t_1().border_color(c(pal.line)).child(row)),
        )
        .into_any_element()
}

#[hot_ui::hot_ui]
pub fn render_people(
    props: &PeopleProps,
    pal: &Palette,
    slots: &mut UiSlots,
    on_action: UiCallback<Action>,
    _window: &mut Window,
    _cx: &mut App,
) -> AnyElement {
    let said = props.said.as_ref().map(|(_, t)| t.as_str());
    let body: AnyElement = if props.loading {
        parts::loading_rows(4, pal)
    } else if let Some(failed) = &props.failed {
        parts::banner("people-failed", failed, Tone::Stop, pal)
    } else {
        let members = section(
            "Members",
            props.members.len(),
            pal,
            list(
                props
                    .members
                    .iter()
                    .enumerate()
                    .map(|(i, m)| member_row(i, m, pal))
                    .collect(),
                pal,
            ),
        );
        // A reason every invitation's button of one kind shares (not an admin) is said once,
        // under the list, not on every row.
        let shared = |buttons: Vec<&ButtonProps>| -> Option<String> {
            let first = buttons.first()?.reason.clone()?;
            (buttons.len() > 1 && buttons.iter().all(|b| b.reason.as_ref() == Some(&first)))
                .then_some(first)
        };
        let common: Vec<String> = [
            shared(
                props
                    .invitations
                    .iter()
                    .filter_map(|r| r.resend.as_ref())
                    .collect(),
            ),
            shared(
                props
                    .invitations
                    .iter()
                    .filter_map(|r| r.revoke.as_ref())
                    .collect(),
            ),
        ]
        .into_iter()
        .flatten()
        .collect();
        let mut skip: Vec<&str> = common.iter().map(String::as_str).collect();
        skip.extend(said);
        let common_buttons: Vec<ButtonProps> = common
            .iter()
            .map(|w| ButtonProps {
                reason: Some(w.clone()),
                ..ButtonProps::default()
            })
            .collect();
        let invitations = (!props.invitations.is_empty()).then(|| {
            section(
                "Pending invitations",
                props.invitations.len(),
                pal,
                v_flex()
                    .gap_2()
                    .child(list(
                        props
                            .invitations
                            .iter()
                            .enumerate()
                            .map(|(i, r)| invitation_row(i, r, &skip, pal, &on_action))
                            .collect(),
                        pal,
                    ))
                    .when_some(
                        reasons(
                            "people-invitations",
                            &common_buttons.iter().collect::<Vec<_>>(),
                            &said.into_iter().collect::<Vec<_>>(),
                            pal,
                        ),
                        |el, r| el.child(r),
                    ),
            )
        });
        let mut buttons = vec![&props.link];
        if let Some(form) = &props.by_email {
            buttons.push(&form.send);
        }
        v_flex()
            .gap_6()
            .w_full()
            .when_some(props.stale.clone(), |el, s| {
                el.child(parts::banner("people-stale", &s, Tone::Warn, pal))
            })
            .when(props.inviting, |el| {
                el.child(invite_card(props, pal, slots, &on_action))
            })
            .children(reasons("people-invite", &buttons, &skip, pal))
            .when_some(props.new_link.clone(), |el, url| {
                el.child(
                    v_flex()
                        .w_full()
                        .gap_2()
                        .p_4()
                        .rounded(brand::RADIUS_ROW)
                        .bg(c(pal.surface))
                        .child(
                            h_flex()
                                .items_center()
                                .justify_between()
                                .child(parts::heading("Invitation link", pal))
                                .child(styled(parts::primary(
                                    "people-link-copy",
                                    "Copy link",
                                    Action::Copy(url.clone()),
                                    &on_action,
                                ))),
                        )
                        .child(parts::mono(url, pal).w_full().min_w_0().whitespace_normal()),
                )
            })
            .child(members)
            .children(invitations)
            .into_any_element()
    };
    let header = h_flex()
        .w_full()
        .gap_3()
        .items_center()
        .child(
            parts::title("People", pal)
                .text_size(px(28.))
                .line_height(px(34.))
                .flex_none(),
        )
        .child(
            parts::quiet(props.team.clone(), pal)
                .flex_1()
                .min_w_0()
                .truncate(),
        )
        .when(!props.loading && props.failed.is_none(), |el| {
            let button = if props.inviting {
                parts::plain(
                    "people-close",
                    "Close",
                    Action::ToggleInviteForm,
                    &on_action,
                )
                .disabled(props.busy)
            } else {
                parts::primary(
                    "people-invite",
                    "Invite people",
                    Action::ToggleInviteForm,
                    &on_action,
                )
                .disabled(!can_invite(props))
            };
            el.child(styled(button))
        });
    v_flex()
        .id("people")
        .size_full()
        .child(
            div()
                .id(if props.inviting {
                    "people-compose-scroll"
                } else {
                    "people-scroll"
                })
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(
                    v_flex()
                        .w_full()
                        .max_w(px(960.))
                        .mx_auto()
                        .px_6()
                        .pt_5()
                        .pb_6()
                        .gap_6()
                        .child(header)
                        .when_some(props.said.clone(), |el, (tone, text)| {
                            el.child(parts::banner("people-said", &text, tone, pal))
                        })
                        .child(body),
                ),
        )
        .into_any_element()
}
