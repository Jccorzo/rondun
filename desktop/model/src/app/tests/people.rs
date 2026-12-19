//! The People screen: every state it can be in, from the server's answers through the core.

use super::*;
use crate::people::{InvitationRowProps, PEOPLE_POLL_MS, PeopleProps};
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
        email_display: (p.name == "Ana").then(|| "ana@example.com".into()),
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
    assert!(!p.inviting);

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
    assert_eq!(p.members[0].email.as_deref(), Some("ana@example.com"));
    assert_eq!(p.members[1].email, None);
    let names: Vec<(&str, &str, bool)> = p
        .members
        .iter()
        .map(|r| (r.name.as_str(), r.role.as_str(), r.you))
        .collect();
    assert_eq!(names, [("Ana", "Owner", true), ("Bob", "Member", false)]);
    let link = row(&p, "Invitation link");
    assert!(link.resend.is_none() && link.mail.is_none());
    assert!(link.revoke.as_ref().unwrap().enabled);
    // T0 is Sun 13 Dec 12:00 UTC; made then, it runs out 48 hours later.
    assert_eq!(link.runs_out, "Runs out on Tue 15 Dec at 12:00");
    assert_eq!(link.sent, None);
    let bob = row(&p, "Bob@example.com");
    assert_eq!(bob.mail.as_deref(), Some("Sent"));
    assert_eq!(bob.sent.as_deref(), Some("30 min ago"));
    assert_eq!(bob.runs_out, "Runs out on Tue 15 Dec at 12:00");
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
        cy.revoke.as_ref().unwrap().reason.as_deref(),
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
    // The clock's poll reads it again meanwhile; the server still says not yet.
    let out = m.update(Msg::Tick { now: later });
    let poll = ask_for(&out, "/members");
    m.update(Msg::Answer {
        id: poll.id,
        status: 200,
        body: members(
            Role::Owner,
            false,
            vec![invitation(
                2,
                Some("bob@example.com"),
                Millis::minutes(2),
                Role::Owner,
            )],
            T0,
        ),
        now: later,
    });
    let out = m.update(Msg::Tick {
        now: later + Millis(1_000),
    });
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
        !row(&p, "bob@example.com").revoke.as_ref().unwrap().enabled,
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
fn the_team_menu_and_sidebar_open_the_people_screen() {
    let a = crate::props::Action::OpenPeople(ACME.into());
    assert_eq!(
        a.msg(T0, String::new),
        Some(Msg::OpenPeople {
            team: TeamId::new(ACME),
            now: T0
        })
    );
    let (mut m, _) = opened();
    let menu = crate::props::Action::OpenInvite(ACME.into());
    m.update(menu.msg(T0, String::new).unwrap());
    assert!(props(&m, T0).inviting);
    m.update(Msg::SetPeopleEmail("draft@example.com".into()));
    m.update(Msg::ToggleInviteForm);
    assert!(!props(&m, T0).inviting);
    m.update(Msg::ToggleInviteForm);
    assert_eq!(m.people.as_ref().unwrap().email, "draft@example.com");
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
        buttons.extend(r.revoke.clone());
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

// ---- Live updates: the person's feed through the core ----

fn account_reads(out: &[Out]) -> usize {
    out.iter()
        .filter(|o| matches!(o, Out::ReadAccount { .. }))
        .count()
}

fn account_read(out: &[Out]) -> u64 {
    out.iter()
        .find_map(|o| match o {
            Out::ReadAccount { generation } => Some(*generation),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no account read in {out:?}"))
}

fn signed_in_answer() -> api::local::AccountAnswer {
    let mut me: api::requests::MeAnswer = serde_json::from_value(testkit::example("me")).unwrap();
    me.person = person(1, "Ana");
    api::local::AccountAnswer::SignedIn {
        server: SERVER.into(),
        me,
    }
}

#[test]
fn a_team_event_reads_the_account_and_the_open_teams_people_again() {
    let (mut m, read) = opened();
    answer_at(&mut m, &read, 200, members(Role::Owner, false, vec![], T0));

    let out = m.update(Msg::MeTeam {
        team: TeamId::new(ACME),
        now: T0,
    });
    assert_eq!(asks_ending(&out, "/members"), 1, "{out:?}");
    assert_eq!(account_reads(&out), 1, "the team list may have changed");

    // Another team: the account only.
    let generation = account_read(&out);
    m.update(Msg::AccountRead {
        generation,
        read: Ok(signed_in_answer()),
        failed: None,
    });
    let out = m.update(Msg::MeTeam {
        team: TeamId::new("7ea40000-0000-4000-8000-0000000000b2"),
        now: T0,
    });
    assert_eq!(asks_ending(&out, "/members"), 0);
    assert_eq!(account_reads(&out), 1);
}

#[test]
fn ready_reads_everything_again_and_the_poll_is_slow_while_the_feed_is_live() {
    let (mut m, read) = opened();
    answer_at(&mut m, &read, 200, members(Role::Owner, false, vec![], T0));
    // Down, as before the feed: the screen is read again on the clock.
    let out = m.update(Msg::Tick {
        now: T0 + Millis(PEOPLE_POLL_MS),
    });
    let poll = ask_for(&out, "/members");
    m.update(Msg::Answer {
        id: poll.id,
        status: 200,
        body: members(Role::Owner, false, vec![], T0),
        now: T0 + Millis(PEOPLE_POLL_MS),
    });

    let t = T0 + Millis(PEOPLE_POLL_MS + 1);
    let out = m.update(Msg::MeReady { now: t });
    let again = ask_for(&out, "/members");
    assert_eq!(account_reads(&out), 1);
    m.update(Msg::Answer {
        id: again.id,
        status: 200,
        body: members(Role::Owner, false, vec![], t),
        now: t,
    });
    // Live: not on the fast clock, only every POLL_WHILE_LIVE_MS.
    let out = m.update(Msg::Tick {
        now: t + Millis(PEOPLE_POLL_MS + 1),
    });
    assert_eq!(asks_ending(&out, "/members"), 0, "live: no fast poll");
    let out = m.update(Msg::Tick {
        now: t + Millis(api::me_feed::POLL_WHILE_LIVE_MS),
    });
    let slow = ask_for(&out, "/members");
    let t = t + Millis(api::me_feed::POLL_WHILE_LIVE_MS);
    m.update(Msg::Answer {
        id: slow.id,
        status: 200,
        body: members(Role::Owner, false, vec![], t),
        now: t,
    });
    // Down again: back to the fast clock.
    m.update(Msg::MeDown { now: t });
    let out = m.update(Msg::Tick {
        now: t + Millis(PEOPLE_POLL_MS),
    });
    assert_eq!(asks_ending(&out, "/members"), 1);
    // The core went away: the feed is down with it.
    m.update(Msg::MeReady { now: t });
    m.update(Msg::Disconnected { now: t });
    assert!(!m.me_live(), "no feed without the core");
}

#[test]
fn a_wake_during_a_read_reads_again_once_it_is_answered() {
    let (mut m, read) = opened();
    // The read in flight may have been made before the change: one more read after it.
    let out = m.update(Msg::MeTeam {
        team: TeamId::new(ACME),
        now: T0,
    });
    assert_eq!(asks_ending(&out, "/members"), 0, "one read at a time");
    let out = m.update(Msg::MeTeam {
        team: TeamId::new(ACME),
        now: T0,
    });
    assert_eq!(asks_ending(&out, "/members"), 0);
    let out = answer_at(&mut m, &read, 200, members(Role::Owner, false, vec![], T0));
    let after = ask_for(&out, "/members");
    let bob = invitation(2, Some("bob@example.com"), Millis::minutes(1), Role::Owner);
    let out = answer_at(
        &mut m,
        &after,
        200,
        members(Role::Owner, false, vec![bob], T0),
    );
    assert_eq!(
        asks_ending(&out, "/members"),
        0,
        "read once more, not twice"
    );
    assert_eq!(props(&m, T0).invitations.len(), 1);
}

#[test]
fn a_wake_during_an_account_read_reads_it_again_after() {
    let (mut m, read) = opened();
    answer_at(&mut m, &read, 200, members(Role::Owner, false, vec![], T0));
    let out = m.update(Msg::WindowActivated { now: T0 });
    let generation = account_read(&out);
    // The read in flight was asked before the change.
    let out = m.update(Msg::MeTeam {
        team: TeamId::new(ACME),
        now: T0,
    });
    assert_eq!(account_reads(&out), 0, "one account read at a time");
    let out = m.update(Msg::AccountRead {
        generation,
        read: Ok(signed_in_answer()),
        failed: None,
    });
    let again = account_read(&out);
    let out = m.update(Msg::AccountRead {
        generation: again,
        read: Ok(signed_in_answer()),
        failed: None,
    });
    assert_eq!(
        account_reads(&out),
        0,
        "read once more, not again and again"
    );
}

#[test]
fn a_writes_words_wait_for_the_newest_read_not_an_older_one() {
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
    let after_write = ask_for(&out, "/members");
    // A newer read goes out before that one is answered (the screen opened again, a wake).
    let out = m.update(Msg::OpenPeople {
        team: TeamId::new(ACME),
        now: T0,
    });
    let newer = ask_for(&out, "/members");
    // The older read's answer is dropped: the list on screen is still the one before the
    // write, so nothing may be said yet.
    answer_at(
        &mut m,
        &after_write,
        200,
        members(Role::Owner, false, vec![done.clone()], T0),
    );
    let p = props(&m, T0);
    assert!(
        p.said.is_none(),
        "said over a list that doesn't show it: {p:?}"
    );
    assert!(p.busy);
    answer_at(
        &mut m,
        &newer,
        200,
        members(Role::Owner, false, vec![done], T0),
    );
    let p = props(&m, T0);
    assert!(!p.busy && p.invitations.is_empty());
    assert_eq!(
        p.said.map(|(_, t)| t).as_deref(),
        Some("Revoked the invitation for bob@example.com.")
    );
}

#[test]
fn a_late_revoke_says_what_happened_and_shows_the_invitation_as_it_is_now() {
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
    // Bob accepted it a moment before.
    let mut accepted = bob.clone();
    accepted.status = InvitationStatus::Accepted.into();
    accepted.accepted_by = Some(person(2, "Bob"));
    accepted.opened_at = Some((T0 - Millis::MINUTE).into());
    accepted.actions = Vec::new();
    let refused = rules::people::invitation_refusal(
        rules::Refusal::new(rules::Code::WrongState),
        InvitationStatus::Accepted,
        Some("Bob"),
        rules::people::InvitationReader::Admin,
    );
    let body = serde_json::to_value(api::ErrorBody::from_refusal(
        &refused,
        Some(api::Current::Invitation(accepted.clone())),
    ))
    .unwrap();
    let out = answer_at(&mut m, &revoke, 409, body);
    // Accepted, the invitation the answer carries is no longer listed: its row leaves at once,
    // before the list is read again.
    let p = props(&m, T0);
    assert!(p.invitations.is_empty(), "{:?}", p.invitations);
    assert!(p.busy, "busy until the list is read again");
    let reread = ask_for(&out, "/members");
    // The server lists only open invitations now.
    answer_at(
        &mut m,
        &reread,
        200,
        members(Role::Owner, false, vec![], T0),
    );
    let p = props(&m, T0);
    assert!(!p.busy);
    assert!(p.invitations.is_empty());
    let (tone, text) = p.said.clone().unwrap();
    assert_eq!(tone, crate::style::Tone::Warn);
    assert_eq!(text, "Bob accepted this invitation already.");
    // Said once, at the top: nowhere else on the screen.
    assert_eq!(
        format!("{p:?}")
            .matches("Bob accepted this invitation already.")
            .count(),
        1,
        "{p:?}"
    );

    // An older server still lists it after the 409: it is not listed on screen either.
    let out = m.update(Msg::OpenPeople {
        team: TeamId::new(ACME),
        now: T0,
    });
    let again = ask_for(&out, "/members");
    answer_at(
        &mut m,
        &again,
        200,
        members(Role::Owner, false, vec![accepted], T0),
    );
    assert!(props(&m, T0).invitations.is_empty());
}

#[test]
fn a_late_send_again_shows_the_invitation_the_answer_carries() {
    let (mut m, read) = opened();
    let bob = invitation(2, Some("bob@example.com"), Millis::minutes(30), Role::Owner);
    answer_at(
        &mut m,
        &read,
        200,
        members(Role::Owner, false, vec![bob.clone()], T0),
    );
    let out = m.update(Msg::ResendInvitation {
        invitation: bob.id.clone(),
        now: T0,
    });
    let resend = ask_for(&out, "/resend");
    // Another admin sent it again first: `stale`, with the invitation as it is, its 48 hours
    // restarted a minute ago.
    let mut now_sent = invitation(2, Some("bob@example.com"), Millis::MINUTE, Role::Owner);
    now_sent.sent_count = 2;
    now_sent.expires_at = (T0 - Millis::MINUTE + rules::people::INVITATION_LIFETIME).into();
    let stale = rules::Refusal::new(rules::Code::Stale);
    let body = serde_json::to_value(api::ErrorBody::from_refusal(
        &stale,
        Some(api::Current::Invitation(now_sent.clone())),
    ))
    .unwrap();
    let out = answer_at(&mut m, &resend, 409, body);
    // Still open, its row is updated at once.
    let p = props(&m, T0);
    let r = row(&p, "bob@example.com");
    assert_eq!(r.sent.as_deref(), Some("1 min ago"));
    assert_eq!(r.runs_out, "Runs out on Tue 15 Dec at 11:59");
    let reread = ask_for(&out, "/members");
    answer_at(
        &mut m,
        &reread,
        200,
        members(Role::Owner, false, vec![now_sent], T0),
    );
    let p = props(&m, T0);
    assert_eq!(p.invitations.len(), 1);
    let text = p.said.clone().unwrap().1;
    assert_eq!(
        format!("{p:?}").matches(text.as_str()).count(),
        1,
        "said once: {p:?}"
    );
}

#[test]
fn send_again_shows_the_fresh_48_hours() {
    let (mut m, read) = opened();
    // Read 47 hours after it was made: an hour left.
    let late = T0 + Millis::hours(47);
    let mut bob = invitation(2, Some("bob@example.com"), Millis::minutes(30), Role::Owner);
    bob.actions = action_views(acts::invitation_actions(
        &InvitationFacts {
            status: InvitationStatus::Open,
            is_email: true,
            sent_count: 1,
            last_sent_at: Some(T0 - Millis::minutes(30)),
            expires_at: Millis::from(bob.expires_at),
            now: late,
            email: EmailService::On,
        },
        &actor(Role::Owner),
    ));
    m.update(Msg::Answer {
        id: read.id,
        status: 200,
        body: members(Role::Owner, false, vec![bob.clone()], late),
        now: late,
    });
    let p = props(&m, late);
    assert_eq!(row(&p, "bob@example.com").runs_out, "Runs out in an hour");
    let out = m.update(Msg::ResendInvitation {
        invitation: bob.id.clone(),
        now: late,
    });
    let resend = ask_for(&out, "/resend");
    // The server restarts its 48 hours.
    let mut sent = bob.clone();
    sent.sent_count = 2;
    sent.sent_at = Some(late.into());
    sent.expires_at = (late + rules::people::INVITATION_LIFETIME).into();
    let mut body = serde_json::to_value(&sent).unwrap();
    body["server_time"] = late.0.into();
    let out = m.update(Msg::Answer {
        id: resend.id,
        status: 200,
        body,
        now: late,
    });
    // The answer's time is on the row at once; the words wait for the list.
    assert_eq!(
        row(&props(&m, late), "bob@example.com").runs_out,
        "Runs out on Thu 17 Dec at 11:00"
    );
    let reread = ask_for(&out, "/members");
    m.update(Msg::Answer {
        id: reread.id,
        status: 200,
        body: members(Role::Owner, false, vec![sent], late),
        now: late,
    });
    let p = props(&m, late);
    assert_eq!(
        row(&p, "bob@example.com").runs_out,
        "Runs out on Thu 17 Dec at 11:00"
    );
    assert_eq!(
        p.said.map(|(_, t)| t).as_deref(),
        Some("Sent again to bob@example.com. The earlier link stops working.")
    );
    // Two hours on, past its first 48 hours, it is still listed.
    let p = props(&m, late + Millis::hours(2));
    assert_eq!(
        row(&p, "bob@example.com").runs_out,
        "Runs out on Thu 17 Dec at 11:00"
    );
}

#[test]
fn rows_say_when_a_link_was_opened_and_settled_ones_are_not_listed() {
    let (mut m, read) = opened();
    let fresh = invitation(1, Some("cy@example.com"), Millis::minutes(5), Role::Owner);
    let mut seen = invitation(2, Some("bob@example.com"), Millis::minutes(30), Role::Owner);
    seen.opened_at = Some((T0 - Millis::minutes(3)).into());
    let mut took = invitation(3, Some("dan@example.com"), Millis::minutes(40), Role::Owner);
    took.status = InvitationStatus::Accepted.into();
    took.accepted_by = Some(person(4, "Dan"));
    took.opened_at = Some((T0 - Millis::minutes(20)).into());
    let mut gone = invitation(4, Some("eve@example.com"), Millis::minutes(50), Role::Owner);
    gone.status = InvitationStatus::Revoked.into();
    let mut out_of_time = invitation(5, Some("fay@example.com"), Millis::minutes(50), Role::Owner);
    out_of_time.status = InvitationStatus::Expired.into();
    out_of_time.expires_at = (T0 - Millis::MINUTE).into();
    // An older server lists them all; only the open ones are shown.
    answer_at(
        &mut m,
        &read,
        200,
        members(
            Role::Owner,
            false,
            vec![fresh, seen, took, gone, out_of_time],
            T0,
        ),
    );
    let p = props(&m, T0);
    assert_eq!(
        row(&p, "cy@example.com").opened.as_deref(),
        Some("Not opened yet")
    );
    assert_eq!(
        row(&p, "bob@example.com").opened.as_deref(),
        Some("Opened 3 min ago")
    );
    let shown: Vec<&str> = p.invitations.iter().map(|r| r.who.as_str()).collect();
    assert_eq!(
        shown,
        ["cy@example.com", "bob@example.com"],
        "accepted, revoked and ran-out ones are not listed"
    );
}

#[test]
fn the_list_is_read_again_when_an_invitation_runs_out() {
    let (mut m, read) = opened();
    let mut soon = invitation(2, Some("bob@example.com"), Millis::minutes(30), Role::Owner);
    soon.expires_at = (T0 + Millis(30_000)).into();
    answer_at(
        &mut m,
        &read,
        200,
        members(Role::Owner, false, vec![soon.clone()], T0),
    );
    // Live: the clock's poll is a minute, longer than the 30 s left.
    let out = m.update(Msg::MeReady { now: T0 });
    let again = ask_for(&out, "/members");
    answer_at(
        &mut m,
        &again,
        200,
        members(Role::Owner, false, vec![soon], T0),
    );
    let out = m.update(Msg::Tick {
        now: T0 + Millis(29_000),
    });
    assert_eq!(asks_ending(&out, "/members"), 0, "not yet");
    assert_eq!(
        row(&props(&m, T0 + Millis(29_000)), "bob@example.com").runs_out,
        "Runs out in a minute"
    );
    // It runs out: it leaves the list at once, before the list is read again.
    assert!(props(&m, T0 + Millis(30_000)).invitations.is_empty());
    let out = m.update(Msg::Tick {
        now: T0 + Millis(30_001),
    });
    assert_eq!(asks_ending(&out, "/members"), 1, "it ran out: read again");
    // And it can't be sent again or revoked from a row that is gone.
    let out = m.update(Msg::RevokeInvitation {
        invitation: api::InvitationId::new("1a710000-0000-4000-8000-000000000002"),
        now: T0 + Millis(30_001),
    });
    assert_eq!(asks_ending(&out, "/revoke"), 0);
}

#[test]
fn an_open_invitation_says_when_it_runs_out_by_the_servers_clock() {
    let (mut m, read) = opened();
    let link = invitation(1, None, Millis(0), Role::Owner);
    answer_at(
        &mut m,
        &read,
        200,
        members(Role::Owner, false, vec![link], T0),
    );
    let line = |now: Millis| row(&props(&m, now), "Invitation link").runs_out.clone();
    assert_eq!(line(T0), "Runs out on Tue 15 Dec at 12:00");
    assert_eq!(line(T0 + Millis::hours(24)), "Runs out tomorrow at 12:00");
    assert_eq!(line(T0 + Millis::hours(25)), "Runs out in 23 hours");
    assert_eq!(
        line(T0 + Millis::hours(47) + Millis::minutes(30)),
        "Runs out in 30 minutes"
    );
}

/// The line is on the person's own clock, like every other time on the desktop: Bogotá reads
/// the same moment five hours earlier, and a clock twelve hours ahead reads it a day later.
#[test]
fn an_open_invitation_says_when_it_runs_out_on_the_local_clock() {
    let (mut m, read) = opened();
    let link = invitation(1, None, Millis(0), Role::Owner);
    answer_at(
        &mut m,
        &read,
        200,
        members(Role::Owner, false, vec![link], T0),
    );
    let line = |m: &AppModel, now: Millis| row(&props(m, now), "Invitation link").runs_out.clone();
    m.offset = Offset(-300);
    assert_eq!(line(&m, T0), "Runs out on Tue 15 Dec at 07:00");
    assert_eq!(
        line(&m, T0 + Millis::hours(24)),
        "Runs out tomorrow at 07:00"
    );
    // Twelve hours ahead of UTC, the same moment is past midnight: Wednesday, not Tuesday.
    m.offset = Offset(720);
    assert_eq!(line(&m, T0), "Runs out on Wed 16 Dec at 00:00");
    assert_eq!(
        line(&m, T0 + Millis::hours(24)),
        "Runs out tomorrow at 00:00"
    );
    // Hours and minutes left are the same on every clock.
    assert_eq!(line(&m, T0 + Millis::hours(25)), "Runs out in 23 hours");
}

// ---- "Invite people…" in All workspaces ----

fn team(id: &str, name: &str, role: Role, personal: bool) -> api::views::TeamView {
    api::views::TeamView {
        id: TeamId::new(id),
        name: name.into(),
        role: role.into(),
        is_personal: personal,
        repositories: Vec::new(),
        cloud: None,
    }
}

/// Signed in as Ana with `teams`, connected, in All workspaces, the team menu open.
fn menu(teams: Vec<api::views::TeamView>) -> AppModel {
    let mut m = AppModel::new(Offset(0));
    core_is_back(&mut m);
    let out = m.update(Msg::Show {
        section: Section::Settings,
        now: T0,
    });
    let api::local::AccountAnswer::SignedIn { server, mut me } = signed_in_answer() else {
        unreachable!()
    };
    me.teams = teams;
    m.update(Msg::AccountRead {
        generation: account_read(&out),
        read: Ok(api::local::AccountAnswer::SignedIn { server, me }),
        failed: None,
    });
    m.update(Msg::ToggleTeamMenu);
    m
}

const BETA: &str = "7ea40000-0000-4000-8000-0000000000b1";
const GAMMA: &str = "7ea40000-0000-4000-8000-0000000000c1";
const OWN: &str = "7ea40000-0000-4000-8000-0000000000a1";

#[test]
fn invite_people_asks_which_team_when_several_take_invitations() {
    let mut m = menu(vec![
        team(ACME, "Acme", Role::Owner, false),
        team(OWN, "Ana", Role::Owner, true),
        team(BETA, "Beta", Role::Admin, false),
        team(GAMMA, "Gamma", Role::Member, false),
    ]);
    let invite = m.shell_props().invite.expect("offered");
    assert_eq!(invite.team, None, "it doesn't pick one");
    let names: Vec<&str> = invite.choices.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(
        names,
        ["Acme", "Beta"],
        "where Ana may invite: not her own workspace, not where she is a member"
    );
    assert!(!invite.asking);

    m.update(Msg::AskInviteTeam);
    assert!(m.team_menu_open, "the menu stays open with the question");
    assert!(m.shell_props().invite.unwrap().asking);

    let out = m.update(Msg::OpenPeople {
        team: TeamId::new(BETA),
        now: T0,
    });
    assert_eq!(m.screen, Screen::People(Section::Settings));
    assert_eq!(m.people.as_ref().unwrap().team, TeamId::new(BETA));
    assert_eq!(asks_ending(&out, &format!("/v0/teams/{BETA}/members")), 1);
    assert!(!m.team_menu_open);
    // Opened again later, it asks again.
    m.update(Msg::ToggleTeamMenu);
    assert!(!m.shell_props().invite.unwrap().asking);
}

#[test]
fn invite_people_opens_the_one_team_that_takes_invitations() {
    let m = menu(vec![
        team(OWN, "Ana", Role::Owner, true),
        team(GAMMA, "Gamma", Role::Member, false),
        team(BETA, "Beta", Role::Admin, false),
    ]);
    let invite = m.shell_props().invite.unwrap();
    assert_eq!(invite.team.as_deref(), Some(BETA));
    assert!(invite.choices.is_empty());
    assert_eq!(invite.reason, None);
}

#[test]
fn invite_people_says_why_when_no_team_takes_invitations() {
    let m = menu(vec![
        team(OWN, "Ana", Role::Owner, true),
        team(GAMMA, "Gamma", Role::Member, false),
    ]);
    let invite = m.shell_props().invite.unwrap();
    assert_eq!(invite.team, None);
    assert!(invite.choices.is_empty());
    assert_eq!(
        invite.reason.as_deref(),
        Some("Only an admin invites people.")
    );
    let m = menu(vec![team(OWN, "Ana", Role::Owner, true)]);
    assert_eq!(
        m.shell_props().invite.unwrap().reason.as_deref(),
        Some("A workspace of your own has no other members. Make a team to work with others.")
    );
}

#[test]
fn invite_people_in_a_chosen_team_opens_that_team() {
    let mut m = menu(vec![
        team(ACME, "Acme", Role::Owner, false),
        team(BETA, "Beta", Role::Admin, false),
        team(GAMMA, "Gamma", Role::Member, false),
    ]);
    m.update(Msg::SelectTeam(Some(TeamId::new(GAMMA))));
    let invite = m.shell_props().invite.unwrap();
    assert_eq!(
        invite.team.as_deref(),
        Some(GAMMA),
        "its People screen says what may be done there"
    );
}

#[test]
fn sidebar_names_follow_team_size_even_when_only_my_agent_is_running() {
    let mut m = connected(&[("working", "mine")]);
    let api::local::AccountAnswer::SignedIn { server, mut me } = signed_in_answer() else {
        unreachable!()
    };
    me.teams = vec![team(ACME, "Acme", Role::Owner, false)];
    m.repositories.data_mut().unwrap().repositories[0].team = Some(TeamId::new(ACME));
    let board = m.boards.values_mut().next().unwrap().data_mut().unwrap();
    board.sessions[0].person = Some(me.person.clone());
    let mut out = vec![];
    m.read_account(&mut out);
    let out = m.update(Msg::AccountRead {
        generation: account_read(&out),
        read: Ok(api::local::AccountAnswer::SignedIn { server, me }),
        failed: None,
    });
    let mut roster = members(Role::Owner, false, vec![], T0);
    answer(&mut m, &ask_for(&out, "/members"), roster.clone());
    let agent = || m.agents_now().people[0].lines[0].meta.clone();
    assert!(agent().starts_with("Ana · Claude Code · "), "{}", agent());

    roster["members"].as_array_mut().unwrap().pop();
    let mut out = vec![];
    m.sync_boards(&mut out, T0);
    answer(&mut m, &ask_for(&out, "/members"), roster);
    assert!(
        m.agents_now().people[0].lines[0]
            .meta
            .starts_with("Claude Code · ")
    );
}

#[test]
fn people_follows_the_workspace_and_keeps_invitation_drafts_separate() {
    let mut m = menu(vec![
        team(ACME, "Acme", Role::Member, false),
        team(BETA, "Beta", Role::Owner, false),
        team(OWN, "Ana", Role::Owner, true),
    ]);
    assert!(m.shell_props().people_team.is_none());
    m.update(Msg::SelectTeam(Some(TeamId::new(ACME))));
    assert_eq!(m.shell_props().people_team.as_deref(), Some(ACME));
    m.update(Msg::OpenPeople {
        team: TeamId::new(ACME),
        now: T0,
    });
    assert!(m.shell_props().people_open);
    m.update(Msg::SetPeopleEmail("draft@example.com".into()));
    let out = m.update(Msg::SelectTeam(Some(TeamId::new(BETA))));
    assert_eq!(asks_ending(&out, &format!("/v0/teams/{BETA}/members")), 1);
    assert_eq!(m.shell_props().people_team.as_deref(), Some(BETA));
    assert!(m.people.as_ref().unwrap().email.is_empty());
    m.update(Msg::SelectLocalWorkspace);
    assert!(m.people.is_none());
    assert!(!m.shell_props().people_open);
    assert!(m.shell_props().people_team.is_none());
    m.update(Msg::SelectTeam(Some(TeamId::new(OWN))));
    assert!(m.shell_props().people_team.is_none());
    let one = menu(vec![team(ACME, "Acme", Role::Member, false)]);
    assert_eq!(one.shell_props().people_team.as_deref(), Some(ACME));
}
