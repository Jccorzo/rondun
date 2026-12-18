//! A team's people and invitations in the test server: `members`, `invitation_create`,
//! `invitation_resend` and `invitation_revoke`, in the browser or the desktop app (a machine
//! token whose surface is `app`), with the moves and the actions taken from `rules`.
//!
//! What it keeps to, because the desktop app depends on it:
//!
//! - the command and agents are refused `not_allowed` (`rules::people::may_manage_people_from`);
//! - only an admin invites, sends again and revokes; a person's own workspace takes no
//!   invitation (`rules::people::may_invite`);
//! - an invitation's id is made by the caller: the same id and body again get the same answer,
//!   another body `id_reused`;
//! - an address with an open invitation is refused `wrong_state` with that invitation as
//!   `current`; an expired one for the address is revoked first;
//! - a link invitation's secret is in the answer that makes it, once; one by email never;
//! - "Send again" carries the count the admin saw: a retry of a send that went through gets the
//!   same answer, any other count `stale`; a send within 10 minutes is `rate_limited` with
//!   `retry_after_ms`;
//! - a revoke of an invitation that isn't open is 409 `wrong_state` with the invitation now;
//! - every 409 of resend and revoke carries the invitation now, and one about an invitation
//!   that is no longer open says what happened to it (`rules::people::invitation_refusal`);
//! - [`FakeServer::open_invitation`] and [`FakeServer::accept_invitation`] do what the
//!   invitation page would: `opened_at`, and `accepted_by`;
//! - every change to an invitation wakes the team's live feeds (`super::me_feed`);
//! - `members` lists only open invitations with time left (`rules::people::invitation_listed`);
//!   an invitation runs out `rules::people::INVITATION_LIFETIME` (48 hours) after it is made,
//!   and "Send again" restarts the 48 hours (`rules::people::invitation_expires_at`).
//!
//! The server's email is [`FakeServer::set_email`]; each email is `sent` at once unless
//! [`FakeServer::set_mail`] says otherwise.

use super::{Answer, Caller, FakeServer, TestPerson, World, json, new_id, refusal, refusal_with};
use api::account::InvitationResend;
use api::requests::{InvitationCreate, MembersAnswer, One};
use api::views::{ActionView, InvitationView, MachineView, MemberView, action_views};
use api::*;
use rules::actions::{self, Actor, InvitationFacts, Surface, TeamFacts};
use rules::email::{EmailService, EmailUse, MailState};
use rules::limit::RateKind;
use rules::people::{
    InvitationMove, InvitationReader, InvitationState, InvitationStatus, InvitedRole, MachineState,
    MembershipFacts, Role,
};
use rules::{Code, Millis, Refusal};

/// An invitation.
#[derive(Clone)]
pub(super) struct Invitation {
    team: TeamId,
    role: InvitedRole,
    state: InvitationState,
    expires_at: Millis,
    /// The address as typed and folded; `None` for a link invitation.
    email: Option<rules::email::Address>,
    sent_count: i32,
    last_sent_at: Option<Millis>,
    mail: MailState,
    invited_by: UserId,
    /// When its link was first opened while open (`rules::people::records_opening`).
    opened_at: Option<Millis>,
    /// Who accepted it.
    accepted_by: Option<UserId>,
    /// The body that made it, for a repeat of the same id.
    made_with: InvitationCreate,
    /// The secret of a link invitation, sent only in the answer that makes it.
    secret: String,
}

#[derive(Default)]
pub(super) struct People {
    pub invitations: std::collections::BTreeMap<InvitationId, Invitation>,
    /// Set by [`FakeServer::set_email`]; on when `None`.
    pub email: Option<EmailService>,
    /// Set by [`FakeServer::rate_limit_once`]: the route's next call is refused for this limit.
    pub limit_once: Option<(String, RateKind)>,
    /// Set by [`FakeServer::set_mail`]: how the next emails go.
    pub mail: Option<MailState>,
}

impl FakeServer {
    /// Whether the server sends email from now on.
    pub fn set_email(&self, service: EmailService) {
        self.with(|w| w.invites.email = Some(service));
    }

    /// How the emails sent from now on go: `pending` (still sending), `sent` or `failed`.
    pub fn set_mail(&self, mail: MailState) {
        self.with(|w| w.invites.mail = Some(mail));
    }

    /// The next call of `route` is refused as past `kind`'s limit (`rules::limit::refusal`),
    /// with `retry_after_ms`. Later calls are answered as usual.
    pub fn rate_limit_once(&self, route: &str, kind: RateKind) {
        self.with(|w| w.invites.limit_once = Some((route.to_owned(), kind)));
    }

    /// Every invitation of `team`: `(id, the address as typed, state)`.
    pub fn invitations(
        &self,
        team: &TeamId,
    ) -> Vec<(InvitationId, Option<String>, InvitationState)> {
        self.with(|w| {
            w.invites
                .invitations
                .iter()
                .filter(|(_, i)| &i.team == team)
                .map(|(id, i)| {
                    (
                        id.clone(),
                        i.email.as_ref().map(|a| a.display.clone()),
                        i.state,
                    )
                })
                .collect()
        })
    }

    /// Opens an invitation's link as its page would: records `opened_at` the first time, while
    /// it is open and has time left.
    pub fn open_invitation(&self, id: &InvitationId) {
        let now = self.clock.now();
        self.with(|w| {
            if let Some(i) = w.invites.invitations.get_mut(id)
                && rules::people::records_opening(i.state, i.expires_at, i.opened_at, now)
            {
                i.opened_at = Some(now);
                let team = i.team.clone();
                w.wake(&team, None);
            }
        });
    }

    /// Accepts an open invitation as `user` would on its page, in the browser: `user` joins the
    /// team with the invitation's role, or keeps their role when in it already.
    pub fn accept_invitation(&self, id: &InvitationId, user: &TestPerson) {
        let now = self.clock.now();
        self.with(|w| {
            let Some(i) = w.invites.invitations.get_mut(id) else {
                return;
            };
            if i.state != InvitationState::Open || !i.expires_at.is_after(now) {
                return;
            }
            i.state = InvitationState::Accepted;
            i.accepted_by = Some(user.id.clone());
            i.opened_at = i.opened_at.or(Some(now));
            let (team, role) = (i.team.clone(), role_of(i.role));
            w.teams
                .entry(team.clone())
                .or_default()
                .entry(user.id.clone())
                .or_insert(role);
            w.wake(&team, None);
        });
    }

    /// Revokes an invitation as another admin would, in the browser.
    pub fn revoke_invitation(&self, id: &InvitationId) {
        self.with(|w| {
            if let Some(i) = w.invites.invitations.get_mut(id) {
                i.state = InvitationState::Revoked;
                let team = i.team.clone();
                w.wake(&team, None);
            }
        });
    }
}

fn surface_of(header: Option<&str>) -> Surface {
    api::surface_from_header(header)
}

fn role_of(role: InvitedRole) -> Role {
    match role {
        InvitedRole::Admin => Role::Admin,
        InvitedRole::Member => Role::Member,
    }
}

impl World {
    fn email_service(&self) -> EmailService {
        self.invites.email.unwrap_or(EmailService::On)
    }

    fn actor(&self, team: &TeamId, user: &UserId, surface: Surface) -> Actor {
        Actor {
            surface,
            role: self.role(team, user),
            is_holders_person: false,
            is_sender: false,
        }
    }

    fn invitation_view(&self, id: &InvitationId, actor: &Actor, now: Millis) -> InvitationView {
        let i = &self.invites.invitations[id];
        let status = rules::people::invitation_status(i.state, i.expires_at, now);
        let facts = InvitationFacts {
            status,
            is_email: i.email.is_some(),
            sent_count: i.sent_count,
            last_sent_at: i.last_sent_at,
            expires_at: i.expires_at,
            now,
            email: self.email_service(),
        };
        InvitationView {
            id: id.clone(),
            role: role_of(i.role).into(),
            status: status.into(),
            expires_at: i.expires_at.into(),
            secret: None,
            email_display: i.email.as_ref().map(|a| a.display.clone()),
            sent_at: i.last_sent_at.map(Time::from),
            sent_count: i.sent_count,
            resend_after: rules::people::invitation_resend_after(i.last_sent_at).map(Time::from),
            mail: i.email.as_ref().map(|_| i.mail.into()),
            invited_by: Some(self.person(&i.invited_by)),
            opened_at: i.opened_at.map(Time::from),
            accepted_by: i.accepted_by.as_ref().map(|u| self.person(u)),
            actions: action_views(actions::invitation_actions(&facts, actor)),
        }
    }

    fn members(&self, team: &TeamId, reader: &UserId, actor: &Actor, now: Millis) -> MembersAnswer {
        let roles = self.teams.get(team).cloned().unwrap_or_default();
        let owners = roles.values().filter(|r| **r == Role::Owner).count() as u32;
        let members = roles
            .iter()
            .map(|(user, role)| MemberView {
                email_display: None,
                person: self.person(user),
                role: (*role).into(),
                actions: action_views(actions::member_actions(
                    MembershipFacts {
                        actor_role: actor.role,
                        actor_is_target: user == reader,
                        target_role: *role,
                        owners,
                    },
                    actor.surface,
                )),
            })
            .collect();
        let machines = self
            .machines
            .iter()
            .filter(|(_, m)| roles.contains_key(&m.user))
            .map(|(id, m)| {
                let state = if m.removed {
                    MachineState::Removed
                } else {
                    MachineState::Active
                };
                MachineView {
                    id: id.clone(),
                    name: m.name.clone(),
                    person: self.person(&m.user),
                    state: state.into(),
                    actions: action_views(actions::machine_actions(
                        state,
                        &m.user == reader,
                        actor,
                    )),
                }
            })
            .collect();
        // Only open invitations with time left, as the server's `WHERE` lists them.
        let invitations = self
            .invites
            .invitations
            .iter()
            .filter(|(_, i)| {
                &i.team == team
                    && rules::people::invitation_listed(rules::people::invitation_status(
                        i.state,
                        i.expires_at,
                        now,
                    ))
            })
            .map(|(id, _)| self.invitation_view(id, actor, now))
            .collect();
        MembersAnswer {
            server_time: now.into(),
            members,
            machines,
            invitations,
            actions: action_views(actions::team_actions(
                actor,
                TeamFacts {
                    is_personal: self.personal.contains(team),
                    email: self.email_service(),
                },
            )),
        }
    }

    /// A refused move in the words of what happened to the invitation, as an admin is told.
    fn late(&self, refused: Refusal, view: &InvitationView) -> Refusal {
        let status = view.status.known().unwrap_or(InvitationStatus::Open);
        let by = view.accepted_by.as_ref().map(|p| p.name.as_str());
        rules::people::invitation_refusal(refused, status, by, InvitationReader::Admin)
    }

    fn one(&self, id: &InvitationId, actor: &Actor, now: Millis) -> serde_json::Value {
        json(&One {
            server_time: now.into(),
            view: self.invitation_view(id, actor, now),
        })
    }
}

/// The one of `actions` that is `action`, refused as not listed when it isn't.
fn verdict(actions: &[ActionView], action: actions::Action) -> Result<(), Refusal> {
    match actions.iter().find(|a| a.action.known() == Some(action)) {
        Some(a) if a.allowed => Ok(()),
        Some(a) => Err(Refusal::with_message(
            Code::NotAllowed,
            a.reason.clone().unwrap_or_default(),
        )),
        None => Err(Refusal::new(Code::NotAllowed)),
    }
}

/// The answer to one of the four routes, or `None` for any other.
pub(super) fn route(
    w: &mut World,
    caller: &Caller,
    m: &api::routes::Matched<'_>,
    surface: Option<&str>,
    body: &[u8],
    now: Millis,
) -> Option<Answer> {
    let name = m.route.name;
    if !matches!(
        name,
        "members" | "invitation_create" | "invitation_resend" | "invitation_revoke"
    ) {
        return None;
    }
    let surface = surface_of(surface);
    if let Err(r) = rules::people::may_manage_people_from(surface) {
        return Some(refusal(r));
    }
    if w.invites
        .limit_once
        .as_ref()
        .is_some_and(|(route, _)| route == name)
        && let Some((_, kind)) = w.invites.limit_once.take()
    {
        let (r, wait) = rules::limit::refusal(kind, now);
        let body = ErrorBody::from_refusal(&r, None).with_retry_after(wait);
        return Some((body.http_status(), json(&body)));
    }
    let answer = match name {
        "members" => {
            let team = TeamId::new(m.param("team").unwrap_or(""));
            if w.role(&team, &caller.user).is_none() {
                return Some(refusal(Refusal::new(Code::NotMember)));
            }
            let actor = w.actor(&team, &caller.user, surface);
            (200, json(&w.members(&team, &caller.user, &actor, now)))
        }
        "invitation_create" => {
            let team = TeamId::new(m.param("team").unwrap_or(""));
            let req: InvitationCreate = match super::parse(body) {
                Ok(r) => r,
                Err(a) => return Some(a),
            };
            create(w, caller, &team, surface, req, now)
        }
        _ => {
            let id = InvitationId::new(m.param("invitation").unwrap_or(""));
            let Some(team) = w.invites.invitations.get(&id).map(|i| i.team.clone()) else {
                return Some(refusal(Refusal::new(Code::NotFound)));
            };
            if w.role(&team, &caller.user).is_none() {
                return Some(refusal(Refusal::new(Code::NotMember)));
            }
            let actor = w.actor(&team, &caller.user, surface);
            if name == "invitation_resend" {
                let req: InvitationResend = match super::parse(body) {
                    Ok(r) => r,
                    Err(a) => return Some(a),
                };
                resend(w, caller, &id, &actor, req, now)
            } else {
                revoke(w, &id, &actor, now)
            }
        }
    };
    // A write that changed something wakes the team's feeds. A repeat answered the same is
    // woken again, which costs a reader one read.
    if name != "members" && (200..300).contains(&answer.0) {
        let team = match m.param("invitation") {
            Some(id) => w
                .invites
                .invitations
                .get(&InvitationId::new(id))
                .map(|i| i.team.clone()),
            None => m.param("team").map(TeamId::new),
        };
        if let Some(team) = team {
            w.wake(&team, None);
        }
    }
    Some(answer)
}

fn create(
    w: &mut World,
    caller: &Caller,
    team: &TeamId,
    surface: Surface,
    req: InvitationCreate,
    now: Millis,
) -> Answer {
    if w.role(team, &caller.user).is_none() {
        return refusal(Refusal::new(Code::NotMember));
    }
    let actor = w.actor(team, &caller.user, surface);
    if let Some(i) = w.invites.invitations.get(&req.id) {
        if i.made_with != req || &i.team != team {
            return refusal(Refusal::new(Code::IdReused));
        }
        let mut one = w.one(&req.id, &actor, now);
        if i.email.is_none() {
            one["secret"] = i.secret.clone().into();
        }
        return (200, one);
    }
    let role = req.role.0;
    let team_actions = actions::team_actions(
        &actor,
        TeamFacts {
            is_personal: w.personal.contains(team),
            email: w.email_service(),
        },
    );
    let wanted = if req.email.is_some() {
        actions::Action::InviteByEmail
    } else {
        actions::Action::Invite
    };
    if let Err(r) = verdict(&action_views(team_actions), wanted) {
        // The server's own guards, with their codes.
        if w.personal.contains(team) {
            return refusal(rules::people::may_invite(true).unwrap_err());
        }
        if req.email.is_some()
            && let Err(off) = rules::email::email_available(w.email_service(), EmailUse::Invitation)
        {
            return refusal(off);
        }
        return refusal(r);
    }
    let email = match req.email.as_deref().map(rules::email::fold) {
        None => None,
        Some(Ok(a)) => Some(a),
        Some(Err(r)) => return refusal(r),
    };
    if let Some(address) = &email {
        // An expired open invitation for the address is revoked first.
        let open: Vec<InvitationId> = w
            .invites
            .invitations
            .iter()
            .filter(|(_, i)| {
                &i.team == team
                    && i.state == InvitationState::Open
                    && i.email.as_ref().is_some_and(|a| a.folded == address.folded)
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in open {
            let i = &w.invites.invitations[&id];
            if i.expires_at.is_after(now) {
                let current = w.invitation_view(&id, &actor, now);
                let r =
                    rules::people::may_invite_address(&address.display, false, true).unwrap_err();
                return refusal_with(r, Current::Invitation(current));
            }
            if let Some(i) = w.invites.invitations.get_mut(&id) {
                i.state = InvitationState::Revoked;
            }
        }
    }
    let secret = new_id().replace('-', "");
    let by_email = email.is_some();
    w.invites.invitations.insert(
        req.id.clone(),
        Invitation {
            team: team.clone(),
            role,
            state: InvitationState::Open,
            expires_at: rules::people::invitation_expires_at(now),
            email,
            sent_count: i32::from(by_email),
            last_sent_at: by_email.then_some(now),
            mail: w.invites.mail.unwrap_or(MailState::Sent),
            invited_by: caller.user.clone(),
            opened_at: None,
            accepted_by: None,
            made_with: req.clone(),
            secret: secret.clone(),
        },
    );
    let mut one = w.one(&req.id, &actor, now);
    if !by_email {
        one["secret"] = secret.into();
    }
    (201, one)
}

fn resend(
    w: &mut World,
    caller: &Caller,
    id: &InvitationId,
    actor: &Actor,
    req: InvitationResend,
    now: Millis,
) -> Answer {
    let view = w.invitation_view(id, actor, now);
    let i = w.invites.invitations[id].clone();
    if !actor.role.is_some_and(Role::is_admin) {
        return refusal(Refusal::with_message(
            Code::NotAllowed,
            "Only an admin sends invitations again.",
        ));
    }
    // A retry of a send that went through: the same answer.
    if i.sent_count == req.sent_count + 1 {
        return (200, w.one(id, actor, now));
    }
    if i.sent_count != req.sent_count {
        return refusal_with(Refusal::new(Code::Stale), Current::Invitation(view));
    }
    let step = rules::people::invitation_step(
        i.state,
        InvitationMove::Resend {
            now,
            expires_at: i.expires_at,
            is_email: i.email.is_some(),
            sent_count: i.sent_count,
            last_sent_at: i.last_sent_at,
        },
    )
    .and_then(|s| {
        rules::email::email_available(w.email_service(), EmailUse::Invitation).map(|()| s)
    });
    match step {
        Ok(state) => {
            let mail = w.invites.mail.unwrap_or(MailState::Sent);
            if let Some(i) = w.invites.invitations.get_mut(id) {
                i.state = state;
                i.sent_count += 1;
                i.last_sent_at = Some(now);
                i.expires_at = rules::people::invitation_expires_at(now);
                i.mail = mail;
                i.secret = new_id().replace('-', "");
                i.invited_by = caller.user.clone();
            }
            (200, w.one(id, actor, now))
        }
        Err(r) if r.code == Code::RateLimited => {
            let wait = rules::people::invitation_resend_wait(i.last_sent_at, now)
                .unwrap_or(Millis::MINUTE);
            let body =
                ErrorBody::from_refusal(&r, Some(Current::Invitation(view))).with_retry_after(wait);
            (body.http_status(), json(&body))
        }
        Err(r) => refusal_with(w.late(r, &view), Current::Invitation(view)),
    }
}

fn revoke(w: &mut World, id: &InvitationId, actor: &Actor, now: Millis) -> Answer {
    if !actor.role.is_some_and(Role::is_admin) {
        return refusal(Refusal::with_message(
            Code::NotAllowed,
            "Only an admin revokes invitations.",
        ));
    }
    let state = w.invites.invitations[id].state;
    match rules::people::invitation_step(state, InvitationMove::Revoke) {
        Ok(next) => {
            if let Some(i) = w.invites.invitations.get_mut(id) {
                i.state = next;
            }
            (200, w.one(id, actor, now))
        }
        Err(r) => {
            let view = w.invitation_view(id, actor, now);
            refusal_with(w.late(r, &view), Current::Invitation(view))
        }
    }
}
