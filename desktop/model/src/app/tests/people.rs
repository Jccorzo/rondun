//! The People screen: every state it can be in, from the server's answers through the core.

use super::*;
use crate::people::{InvitationRowProps, PeopleProps};
use crate::props::ScreenProps;
use api::PersonRef;
use api::views::{InvitationView, MemberView, action_views};
use rules::actions::{self as acts, Actor, InvitationFacts, Surface, TeamFacts};
use rules::email::{EmailService, MailState};
use rules::people::{InvitationStatus, MembershipFacts, Role};

const ACME: &str = "7ea40000-0000-4000-8000-000000000001";
const SERVER: &str = "https://api.rondun.com";

fn person(id: u8, name: &str) -> PersonRef {
    PersonRef {
        id: api::UserId::new(format!("a0a00000-0000-4000-8000-0000000000{id:02}")),
        name: name.into(),
    }
}

fn actor(role: Role) -> Actor {
    Actor {
        surface: Surface::App,
        role: Some(role),
        is_holders_person: false,
        is_sender: false,
    }
}

/// An open invitation, by email when `email`, last sent `sent_ago` before `T0`.
fn invitation(n: u8, email: Option<&str>, sent_ago: Millis, reader: Role) -> InvitationView {
    let sent_at = email.map(|_| T0 - sent_ago);
    let facts = InvitationFacts {
        status: InvitationStatus::Open,
        is_email: email.is_some(),
        sent_count: i32::from(email.is_some()),
        last_sent_at: sent_at,
        expires_at: T0 + rules::people::INVITATION_LIFETIME,
        now: T0,
        email: EmailService::On,
    };
    InvitationView {
        id: api::InvitationId::new(format!("1a710000-0000-4000-8000-0000000000{n:02}")),
        role: Role::Member.into(),
        status: InvitationStatus::Open.into(),
        expires_at: facts.expires_at.into(),
        secret: None,
        email_display: email.map(str::to_owned),
        sent_at: sent_at.map(Into::into),
        sent_count: facts.sent_count,
        resend_after: rules::people::invitation_resend_after(sent_at).map(Into::into),
        mail: email.map(|_| MailState::Sent.into()),
        invited_by: Some(person(1, "Ana")),
        opened_at: None,
        accepted_by: None,
        actions: action_views(acts::invitation_actions(&facts, &actor(reader))),
    }
}

/// `members` as the server answers the desktop app: Ana (owner) and Bob, read by `reader`.
fn members(
    reader: Role,
    personal: bool,
    invitations: Vec<InvitationView>,
    server_time: Millis,
) -> serde_json::Value {
    let member = |p: PersonRef, role: Role| MemberView {
        person: p,
        role: role.into(),
        actions: action_views(acts::member_actions(
            MembershipFacts {
                actor_role: Some(reader),
                actor_is_target: false,
                target_role: role,
                owners: 1,
            },
            Surface::App,
        )),
    };
    serde_json::to_value(api::requests::MembersAnswer {
        server_time: server_time.into(),
        members: vec![
            member(person(1, "Ana"), Role::Owner),
            member(person(2, "Bob"), Role::Member),
        ],
        machines: Vec::new(),
        invitations,
        actions: action_views(acts::team_actions(
            &actor(reader),
            TeamFacts {
                is_personal: personal,
                email: EmailService::On,
            },
        )),
    })
    .unwrap()
}

/// Signed in as Ana, connected, on Acme's People screen; returns the list's request.
fn opened() -> (AppModel, Ask) {
    let mut m = AppModel::new(Offset(0));
    core_is_back(&mut m);
    let mut me: api::requests::MeAnswer = serde_json::from_value(testkit::example("me")).unwrap();
    me.person = person(1, "Ana");
    let out = m.update(Msg::Show {
        section: Section::Settings,
        now: T0,
    });
    if let Some(generation) = out.iter().find_map(|o| match o {
        Out::ReadAccount { generation } => Some(*generation),
        _ => None,
    }) {
        m.update(Msg::AccountRead {
            generation,
            read: Ok(api::local::AccountAnswer::SignedIn {
                server: SERVER.into(),
                me,
            }),
            failed: None,
        });
    }
    let out = m.update(Msg::OpenPeople {
        team: TeamId::new(ACME),
        now: T0,
    });
    let read = ask_for(&out, &format!("/v0/teams/{ACME}/members"));
    (m, read)
}

fn props(m: &AppModel, now: Millis) -> PeopleProps {
    let ScreenProps::People(p) = m.screen_props(now) else {
        panic!("the People screen");
    };
    p
}

fn answer_at(m: &mut AppModel, a: &Ask, status: u16, body: serde_json::Value) -> Vec<Out> {
    m.update(Msg::Answer {
        id: a.id,
        status,
        body,
        now: T0,
    })
}

fn refusal(code: rules::Code, message: &str) -> serde_json::Value {
    serde_json::to_value(api::ErrorBody::from_refusal(
        &rules::Refusal::with_message(code, message),
        None,
    ))
    .unwrap()
}

fn one(view: &InvitationView) -> serde_json::Value {
    let mut v = serde_json::to_value(view).unwrap();
    v["server_time"] = T0.0.into();
    v
}

fn row<'a>(p: &'a PeopleProps, who: &str) -> &'a InvitationRowProps {
    p.invitations
        .iter()
        .find(|r| r.who == who)
        .unwrap_or_else(|| panic!("no invitation for {who}: {:?}", p.invitations))
}

#[test]
fn the_screen_loads_then_lists_members_and_open_invitations() {
    let (mut m, read) = opened();
    assert_eq!(m.screen, Screen::People(Section::Settings));
    let p = props(&m, T0);
    assert!(p.loading && p.members.is_empty());
    assert_eq!(p.team, "Acme");
    assert_eq!(
        p.web_url.as_deref(),
        Some("https://app.rondun.com/t/7ea40000-0000-4000-8000-000000000001/people")
    );

    let invitations = vec![
        invitation(1, None, Millis(0), Role::Owner),
        invitation(2, Some("Bob@example.com"), Millis::minutes(30), Role::Owner),
    ];
    answer_at(
        &mut m,
        &read,
        200,
        members(Role::Owner, false, invitations, T0),
    );
    let p = props(&m, T0);
    assert!(!p.loading && p.failed.is_none());
    let names: Vec<(&str, &str, bool)> = p
        .members
        .iter()
        .map(|r| (r.name.as_str(), r.role.as_str(), r.you))
        .collect();
    assert_eq!(names, [("Ana", "Owner", true), ("Bob", "Member", false)]);
    let link = row(&p, "Invitation link");
    assert!(link.resend.is_none() && link.mail.is_none());
    assert!(link.revoke.enabled);
    assert_eq!(link.when, "expires in 7 d");
    let bob = row(&p, "Bob@example.com");
    assert_eq!(bob.mail.as_deref(), Some("Sent"));
    assert_eq!(bob.when, "sent 30 min ago");
    assert!(
        bob.resend
            .as_ref()
            .is_some_and(|b| b.enabled && b.label == "Send again")
    );
    let form = p.by_email.expect("the server offers invite_by_email");
    assert!(form.send.enabled);
    assert!(p.link.enabled);
    assert_eq!(p.link.label, "Create an invitation link");
}

#[test]
fn an_empty_team_shows_no_invitation_and_a_failed_read_says_why() {
    let (mut m, read) = opened();
    answer_at(&mut m, &read, 200, members(Role::Owner, false, vec![], T0));
    let p = props(&m, T0);
    assert!(p.invitations.is_empty());
    assert_eq!(p.members.len(), 2);

    // The next read fails: the list stays, with why.
    let out = m.update(Msg::OpenPeople {
        team: TeamId::new(ACME),
        now: T0,
    });
    let again = ask_for(&out, "/members");
    answer_at(
        &mut m,
        &again,
        503,
        refusal(
            rules::Code::NoAnswer,
            "The team server didn't answer: timed out",
        ),
    );
    let p = props(&m, T0);
    assert_eq!(p.members.len(), 2);
    assert_eq!(
        p.stale.as_deref(),
        Some("The team server didn't answer: timed out")
    );

    // A first read that fails shows only why.
    let (mut m, read) = opened();
    answer_at(
        &mut m,
        &read,
        403,
        refusal(
            rules::Code::NotAllowed,
            "A person does this in the browser.",
        ),
    );
    let p = props(&m, T0);
    assert_eq!(
        p.failed.as_deref(),
        Some("A person does this in the browser.")
    );
    assert!(p.web_url.is_some(), "the web app is still offered");
}

#[test]
fn refused_actions_show_the_servers_reasons() {
    // A member: the server says only an admin invites.
    let (mut m, read) = opened();
    let inv = invitation(2, Some("cy@example.com"), Millis::minutes(30), Role::Member);
    answer_at(
        &mut m,
        &read,
        200,
        members(Role::Member, false, vec![inv], T0),
    );
    let p = props(&m, T0);
    assert!(!p.link.enabled);
    assert_eq!(
        p.link.reason.as_deref(),
        Some("Only an admin invites people.")
    );
    let form = p.by_email.clone().expect("listed, refused");
    assert_eq!(
        form.send.reason.as_deref(),
        Some("Only an admin invites people.")
    );
    let cy = row(&p, "cy@example.com");
    assert_eq!(
        cy.revoke.reason.as_deref(),
        Some("Only an admin revokes invitations.")
    );
    // Pressing anyway sends nothing.
    let out = m.update(Msg::CreateInvitationLink {
        id: api::InvitationId::new("x"),
        now: T0,
    });
    assert!(asks(&out).is_empty());

    // A person's own workspace.
    let (mut m, read) = opened();
    answer_at(&mut m, &read, 200, members(Role::Owner, true, vec![], T0));
    let p = props(&m, T0);
    assert_eq!(
        p.link.reason.as_deref(),
        Some("A workspace of your own has no other members. Make a team to work with others.")
    );
}

#[test]
fn an_older_server_is_offered_no_invite_by_email() {
    let (mut m, read) = opened();
    let mut body = members(Role::Owner, false, vec![], T0);
    body["actions"] = serde_json::json!([{"action": "invite", "allowed": true}]);
    answer_at(&mut m, &read, 200, body);
    let p = props(&m, T0);
    assert!(p.by_email.is_none(), "an old server ignores the address");
    assert!(p.link.enabled);
    m.update(Msg::SetPeopleEmail("bob@example.com".into()));
    let out = m.update(Msg::InviteByEmail {
        id: api::InvitationId::new("x"),
        now: T0,
    });
    assert!(asks(&out).is_empty(), "nothing is sent by email: {out:?}");
}

#[test]
fn inviting_by_email_is_busy_until_the_list_read_after_it_is_on_screen() {
    let (mut m, read) = opened();
    answer_at(&mut m, &read, 200, members(Role::Owner, false, vec![], T0));
    m.update(Msg::SetPeopleEmail(" Cy@Example.com ".into()));
    m.update(Msg::SetPeopleRole(rules::people::InvitedRole::Admin));
    let out = m.update(Msg::InviteByEmail {
        id: api::InvitationId::new("1a710000-0000-4000-8000-000000000009"),
        now: T0,
    });
    let create = ask_for(&out, &format!("/v0/teams/{ACME}/invitations"));
    assert_eq!(
        create.body,
        Some(serde_json::json!({
            "id": "1a710000-0000-4000-8000-000000000009",
            "role": "admin",
            "email": "Cy@Example.com",
        }))
    );
    let p = props(&m, T0);
    assert!(p.busy && !p.link.enabled);
    assert!(p.said.is_none(), "nothing is said before the answer");

    let mut made = invitation(9, Some("Cy@Example.com"), Millis(0), Role::Owner);
    made.id = api::InvitationId::new("1a710000-0000-4000-8000-000000000009");
    made.role = Role::Admin.into();
    let out = answer_at(&mut m, &create, 201, one(&made));
    let reread = ask_for(&out, "/members");
    let p = props(&m, T0);
    assert!(
        p.busy,
        "busy until the list read after the answer is on screen"
    );
    assert!(p.invitations.is_empty(), "the list isn't read yet");
    assert_eq!(
        p.by_email.unwrap().email,
        "",
        "the address is cleared on success"
    );

    answer_at(
        &mut m,
        &reread,
        200,
        members(Role::Owner, false, vec![made], T0),
    );
    let p = props(&m, T0);
    assert!(!p.busy);
    assert_eq!(
        p.said,
        Some((
            crate::style::Tone::Ok,
            "Invited Cy@Example.com, admin, sent just now".into()
        ))
    );
    assert_eq!(row(&p, "Cy@Example.com").role, "Admin");
}

#[test]
fn an_address_the_rules_refuse_is_said_before_anything_is_sent() {
    let (mut m, read) = opened();
    answer_at(&mut m, &read, 200, members(Role::Owner, false, vec![], T0));
    m.update(Msg::SetPeopleEmail("not an address".into()));
    let out = m.update(Msg::InviteByEmail {
        id: api::InvitationId::new("x"),
        now: T0,
    });
    assert!(asks(&out).is_empty());
    let p = props(&m, T0);
    let form = p.by_email.unwrap();
    assert_eq!(
        form.error.as_deref(),
        Some(
            rules::email::fold("not an address")
                .unwrap_err()
                .message
                .as_str()
        )
    );
    assert_eq!(form.email, "not an address", "what was typed stays");
}

#[test]
fn an_error_keeps_what_was_typed_and_a_retry_without_an_answer_is_the_same_request() {
    let (mut m, read) = opened();
    answer_at(&mut m, &read, 200, members(Role::Owner, false, vec![], T0));
    m.update(Msg::SetPeopleEmail("cy@example.com".into()));
    let out = m.update(Msg::InviteByEmail {
        id: api::InvitationId::new("first"),
        now: T0,
    });
    let create = ask_for(&out, "/invitations");
    // The core lost the server: no answer.
    let out = answer_at(
        &mut m,
        &create,
        503,
        refusal(
            rules::Code::NoAnswer,
            "The team server didn't answer: reset",
        ),
    );
    let reread = ask_for(&out, "/members");
    answer_at(
        &mut m,
        &reread,
        200,
        members(Role::Owner, false, vec![], T0),
    );
    let p = props(&m, T0);
    assert_eq!(p.by_email.as_ref().unwrap().email, "cy@example.com");
    assert!(
        p.said
            .as_ref()
            .is_some_and(|(_, t)| t.contains("may or may not have been made")),
        "{:?}",
        p.said
    );
    // Trying again sends the same id, so the server can't make a second one.
    let out = m.update(Msg::InviteByEmail {
        id: api::InvitationId::new("second"),
        now: T0,
    });
    let again = ask_for(&out, "/invitations");
    assert_eq!(again.body.as_ref().unwrap()["id"], "first");
    // Another address is another invitation.
    answer_at(&mut m, &again, 409, refusal(rules::Code::WrongState, "x"));
    m.update(Msg::SetPeopleEmail("dee@example.com".into()));
    let reread = m.people.as_ref().map(|p| p.list.generation()).unwrap();
    m.update(Msg::Answer {
        id: reread,
        status: 200,
        body: members(Role::Owner, false, vec![], T0),
        now: T0,
    });
    let out = m.update(Msg::InviteByEmail {
        id: api::InvitationId::new("third"),
        now: T0,
    });
    assert_eq!(ask_for(&out, "/invitations").body.unwrap()["id"], "third");
}

#[test]
fn send_again_counts_down_in_the_rules_words_then_reads_the_list_again() {
    let (mut m, read) = opened();
    let bob = invitation(2, Some("bob@example.com"), Millis::minutes(2), Role::Owner);
    answer_at(
        &mut m,
        &read,
        200,
        members(Role::Owner, false, vec![bob], T0),
    );
    let p = props(&m, T0);
    let resend = row(&p, "bob@example.com").resend.clone().unwrap();
    assert!(!resend.enabled);
    assert_eq!(
        resend.reason.as_deref(),
        Some("It was sent a moment ago. You can send it again in 8 minutes.")
    );
    // A minute later, by the app's clock since the answer.
    let later = T0 + Millis::minutes(7) + Millis(30_000);
    let p = props(&m, later);
    assert_eq!(
        row(&p, "bob@example.com")
            .resend
            .as_ref()
            .unwrap()
            .reason
            .as_deref(),
        Some("It was sent a moment ago. You can send it again in a minute.")
    );
    let out = m.update(Msg::Tick { now: later });
    assert_eq!(asks_ending(&out, "/members"), 0, "not yet");
    // Its 10 minutes are over: the server is asked again, once.
    let after = T0 + Millis::minutes(8) + Millis(1);
    let out = m.update(Msg::Tick { now: after });
    let reread = ask_for(&out, "/members");
    let out = m.update(Msg::Tick {
        now: after + Millis(1_000),
    });
    assert_eq!(asks_ending(&out, "/members"), 0, "one read at a time");
    let bob = invitation(2, Some("bob@example.com"), Millis::minutes(10), Role::Owner);
    m.update(Msg::Answer {
        id: reread.id,
        status: 200,
        body: members(Role::Owner, false, vec![bob], after),
        now: after,
    });
    let p = props(&m, after);
    assert!(row(&p, "bob@example.com").resend.as_ref().unwrap().enabled);
    let out = m.update(Msg::Tick {
        now: after + Millis(2_000),
    });
    assert_eq!(
        asks_ending(&out, "/members"),
        0,
        "read once, not every second"
    );

    // Send again carries the count on screen.
    let id = "1a710000-0000-4000-8000-000000000002";
    let out = m.update(Msg::ResendInvitation {
        invitation: api::InvitationId::new(id),
        now: after,
    });
    let resend = ask_for(&out, &format!("/v0/invitations/{id}/resend"));
    assert_eq!(resend.body, Some(serde_json::json!({"sent_count": 1})));
}

#[test]
fn a_rate_limited_answer_holds_its_button_for_the_wait_and_keeps_the_address() {
    let (mut m, read) = opened();
    answer_at(&mut m, &read, 200, members(Role::Owner, false, vec![], T0));
    m.update(Msg::SetPeopleEmail("cy@example.com".into()));
    let out = m.update(Msg::InviteByEmail {
        id: api::InvitationId::new("x"),
        now: T0,
    });
    let create = ask_for(&out, "/invitations");
    let (r, wait) = rules::limit::refusal(rules::limit::RateKind::InvitationsPerTeamDay, T0);
    let body = serde_json::to_value(api::ErrorBody::from_refusal(&r, None).with_retry_after(wait))
        .unwrap();
    let out = answer_at(&mut m, &create, 429, body);
    let reread = ask_for(&out, "/members");
    answer_at(
        &mut m,
        &reread,
        200,
        members(Role::Owner, false, vec![], T0),
    );
    let p = props(&m, T0);
    assert_eq!(p.said, Some((crate::style::Tone::Stop, r.message.clone())));
    let form = p.by_email.unwrap();
    assert_eq!(form.email, "cy@example.com");
    assert!(!form.send.enabled);
    assert_eq!(form.send.reason.as_deref(), Some(r.message.as_str()));
    // The link isn't the refused action: it may still be made.
    assert!(p.link.enabled);
    // Once the wait is over, the server's actions decide again.
    let p = props(&m, T0 + wait);
    assert!(p.by_email.unwrap().send.enabled);
}

#[test]
fn a_revoke_refused_409_reads_again_and_shows_what_is_now() {
    let (mut m, read) = opened();
    let bob = invitation(2, Some("bob@example.com"), Millis::minutes(30), Role::Owner);
    answer_at(
        &mut m,
        &read,
        200,
        members(Role::Owner, false, vec![bob.clone()], T0),
    );
    let out = m.update(Msg::RevokeInvitation {
        invitation: bob.id.clone(),
        now: T0,
    });
    let revoke = ask_for(&out, "/revoke");
    let p = props(&m, T0);
    assert!(p.busy);
    assert!(
        !row(&p, "bob@example.com").revoke.enabled,
        "one write at a time"
    );
    // Another admin revoked it first.
    let mut now_revoked = bob.clone();
    now_revoked.status = InvitationStatus::Revoked.into();
    let body = serde_json::to_value(api::ErrorBody::from_refusal(
        &rules::Refusal::new(rules::Code::WrongState),
        Some(api::Current::Invitation(now_revoked.clone())),
    ))
    .unwrap();
    let out = answer_at(&mut m, &revoke, 409, body);
    let reread = ask_for(&out, "/members");
    assert!(props(&m, T0).busy, "busy until the list is read again");
    answer_at(
        &mut m,
        &reread,
        200,
        members(Role::Owner, false, vec![now_revoked], T0),
    );
    let p = props(&m, T0);
    assert!(!p.busy);
    assert!(
        p.invitations.is_empty(),
        "a revoked invitation isn't listed"
    );
    let (tone, text) = p.said.unwrap();
    assert_eq!(tone, crate::style::Tone::Warn);
    assert!(text.starts_with(rules::Code::WrongState.label()), "{text}");
}

#[test]
fn a_revoke_that_succeeds_says_so_only_with_the_new_list() {
    let (mut m, read) = opened();
    let bob = invitation(2, Some("bob@example.com"), Millis::minutes(30), Role::Owner);
    answer_at(
        &mut m,
        &read,
        200,
        members(Role::Owner, false, vec![bob.clone()], T0),
    );
    let out = m.update(Msg::RevokeInvitation {
        invitation: bob.id.clone(),
        now: T0,
    });
    let revoke = ask_for(&out, "/revoke");
    let mut done = bob.clone();
    done.status = InvitationStatus::Revoked.into();
    let out = answer_at(&mut m, &revoke, 200, one(&done));
    assert!(
        props(&m, T0).said.is_none(),
        "said with the list, not before"
    );
    let reread = ask_for(&out, "/members");
    answer_at(
        &mut m,
        &reread,
        200,
        members(Role::Owner, false, vec![done], T0),
    );
    let p = props(&m, T0);
    assert_eq!(
        p.said.map(|(_, t)| t).as_deref(),
        Some("Revoked the invitation for bob@example.com.")
    );
}

#[test]
fn a_link_is_shown_once_with_its_url() {
    let (mut m, read) = opened();
    answer_at(&mut m, &read, 200, members(Role::Owner, false, vec![], T0));
    let out = m.update(Msg::CreateInvitationLink {
        id: api::InvitationId::new("1a710000-0000-4000-8000-000000000007"),
        now: T0,
    });
    let create = ask_for(&out, "/invitations");
    assert_eq!(
        create.body,
        Some(serde_json::json!({"id": "1a710000-0000-4000-8000-000000000007", "role": "member"}))
    );
    let mut made = invitation(7, None, Millis(0), Role::Owner);
    made.secret = Some("s3cret".into());
    let out = answer_at(&mut m, &create, 201, one(&made));
    let reread = ask_for(&out, "/members");
    made.secret = None;
    answer_at(
        &mut m,
        &reread,
        200,
        members(Role::Owner, false, vec![made], T0),
    );
    let p = props(&m, T0);
    assert_eq!(
        p.new_link.as_deref(),
        Some("https://app.rondun.com/invitations/1a710000-0000-4000-8000-000000000007#s3cret")
    );
    // Copy is the app's clipboard.
    assert_eq!(
        m.update(Msg::Copy(p.new_link.clone().unwrap())),
        vec![Out::Copy(p.new_link.unwrap())]
    );
    // Back, and in again: the link isn't shown a second time.
    m.update(Msg::Back);
    assert_eq!(m.screen, Screen::Section(Section::Settings));
    m.update(Msg::OpenPeople {
        team: TeamId::new(ACME),
        now: T0,
    });
    assert!(props(&m, T0).new_link.is_none());
}

#[test]
fn older_and_stray_answers_are_dropped() {
    let (mut m, first) = opened();
    // Opened again before the first answer: a newer read.
    let out = m.update(Msg::OpenPeople {
        team: TeamId::new(ACME),
        now: T0,
    });
    let second = ask_for(&out, "/members");
    let bob = invitation(2, Some("bob@example.com"), Millis::minutes(30), Role::Owner);
    answer_at(
        &mut m,
        &second,
        200,
        members(Role::Owner, false, vec![bob], T0),
    );
    answer_at(&mut m, &first, 200, members(Role::Owner, false, vec![], T0));
    assert_eq!(
        props(&m, T0).invitations.len(),
        1,
        "the older answer is dropped"
    );

    // A write's answer after the screen closed changes nothing and says nothing.
    let out = m.update(Msg::CreateInvitationLink {
        id: api::InvitationId::new("x"),
        now: T0,
    });
    let create = ask_for(&out, "/invitations");
    m.update(Msg::Back);
    let out = answer_at(
        &mut m,
        &create,
        201,
        one(&invitation(3, None, Millis(0), Role::Owner)),
    );
    assert!(asks(&out).is_empty(), "nothing is read for a closed screen");
    assert!(m.people.is_none());

    // Another team's list doesn't land on this one.
    let (mut m, read) = opened();
    m.update(Msg::OpenPeople {
        team: TeamId::new("7ea40000-0000-4000-8000-0000000000a1"),
        now: T0,
    });
    answer_at(&mut m, &read, 200, members(Role::Owner, false, vec![], T0));
    assert!(props(&m, T0).loading);
}

#[test]
fn losing_the_core_ends_a_write_with_no_answer_and_nothing_reported_done() {
    let (mut m, read) = opened();
    answer_at(&mut m, &read, 200, members(Role::Owner, false, vec![], T0));
    m.update(Msg::SetPeopleEmail("cy@example.com".into()));
    m.update(Msg::InviteByEmail {
        id: api::InvitationId::new("x"),
        now: T0,
    });
    m.update(Msg::Disconnected { now: T0 });
    let p = props(&m, T0);
    assert!(!p.busy, "nothing stays busy for an answer that can't come");
    let (tone, text) = p.said.unwrap();
    assert_eq!(tone, crate::style::Tone::Warn);
    assert!(text.contains("may or may not"), "{text}");
    assert_eq!(p.by_email.unwrap().email, "cy@example.com");
    // Back: the list is read again.
    let out = core_is_back(&mut m);
    assert_eq!(asks_ending(&out, "/members"), 1);
}

#[test]
fn the_team_menu_and_settings_open_the_people_screen() {
    let a = crate::props::Action::OpenPeople(ACME.into());
    assert_eq!(
        a.msg(T0, String::new),
        Some(Msg::OpenPeople {
            team: TeamId::new(ACME),
            now: T0
        })
    );
    let a = crate::props::Action::InviteByEmail;
    assert_eq!(
        a.msg(T0, || "fresh".into()),
        Some(Msg::InviteByEmail {
            id: api::InvitationId::new("fresh"),
            now: T0
        })
    );
    assert_eq!(
        crate::props::Action::SetPeopleRole("owner".into()).msg(T0, String::new),
        None,
        "nobody is invited as owner"
    );
}

/// The reasons the screen shows are the server's, never the app's.
#[test]
fn every_disabled_button_says_why() {
    let (mut m, read) = opened();
    let inv = invitation(2, Some("cy@example.com"), Millis::minutes(30), Role::Member);
    answer_at(
        &mut m,
        &read,
        200,
        members(Role::Member, false, vec![inv], T0),
    );
    let p = props(&m, T0);
    let mut buttons = vec![p.link.clone(), p.by_email.unwrap().send];
    for r in &p.invitations {
        buttons.push(r.revoke.clone());
        buttons.extend(r.resend.clone());
    }
    for b in buttons {
        assert_eq!(b.enabled, b.reason.is_none(), "{b:?}");
    }
}

#[test]
fn a_member_is_told_why_not_and_not_a_countdown() {
    let (mut m, read) = opened();
    let cy = invitation(2, Some("cy@example.com"), Millis::minutes(2), Role::Member);
    answer_at(
        &mut m,
        &read,
        200,
        members(Role::Member, false, vec![cy], T0),
    );
    let p = props(&m, T0);
    assert_eq!(
        row(&p, "cy@example.com")
            .resend
            .as_ref()
            .unwrap()
            .reason
            .as_deref(),
        Some("Only an admin sends invitations again.")
    );
}
