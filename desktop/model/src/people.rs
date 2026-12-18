//! The People screen of a team: who is in it, the open invitations, and inviting someone, by
//! email or with a link (plan "email sign-in and invitations", 1.4).
//!
//! The team server decides everything. The app reads `members` through the core, which
//! forwards it with the machine token as the desktop app; every button is one of the answer's
//! actions, and a refused one shows the server's reason. "Invite by email" is offered only when
//! the answer lists `invite_by_email`: an older server ignores `email` and would make a link.
//! Changing a member's role and removing a member stay in the web app.
//!
//! One write at a time: [`Step`] is the one place that says what is on its way and what is said
//! after. Busy lasts until the server answered **and** the list read after that answer is on
//! screen, so nothing is said that the list doesn't show. A refusal says the server's sentence;
//! nothing is reported done that the server didn't answer. What the person typed stays until a
//! write succeeds, and a write that got no answer keeps its id, so trying again is the same
//! request (the server answers a repeated id with what it did the first time). A 409 carries the
//! invitation as it is now: its row shows that at once, or leaves the list when the invitation is
//! no longer open, and the server's sentence ("Ana accepted this invitation already.") is said
//! once, above the list read after it.
//!
//! Only open invitations with time left are listed ([`listed`],
//! `rules::people::invitation_listed`): the server lists no other, and a row leaves the screen as
//! soon as its `expires_at` passes by the server's clock, before the list is read again. Each row
//! says when it runs out (`rules::people::invitation_runs_out_line`, on the local clock).
//!
//! The list is read again when the person's live feed wakes the app ([`People::wake`]): at once,
//! or right after the read in flight, which may have been asked before the change. Older answers
//! are dropped by their generation. On the clock ([`People::due`]) it is read again every
//! [`PEOPLE_POLL_MS`] while the feed is down, every `api::me_feed::POLL_WHILE_LIVE_MS` while it
//! is live, and when an invitation runs out or may be sent again by the server's clock.

use api::requests::{MembersAnswer, One};
use api::views::{ActionView, InvitationView};
use api::{InvitationId, TeamId};
use hot_ui::HotValue;
use rules::actions::Action as Do;
use rules::email::MailState;
use rules::people::{InvitationState, InvitationStatus, InvitedRole};
use rules::{ClosedList, Millis};

use crate::clock::length;
use crate::load::{Failure, Load, Shown};
use crate::style::Tone;

/// A write the person asked for.
#[derive(Clone, Debug, PartialEq)]
pub enum Write {
    /// "Invite by email": the invitation's id (kept for a retry), the address as typed, the
    /// role.
    ByEmail {
        id: InvitationId,
        email: String,
        role: InvitedRole,
    },
    /// "Create an invitation link".
    Link { id: InvitationId, role: InvitedRole },
    /// "Send again", with the count of emails the person saw.
    Resend {
        invitation: InvitationId,
        sent_count: i32,
        who: String,
    },
    /// "Revoke".
    Revoke {
        invitation: InvitationId,
        who: String,
    },
}

impl Write {
    /// The action the server's answer gates this write with.
    pub fn action(&self) -> Do {
        match self {
            Write::ByEmail { .. } => Do::InviteByEmail,
            Write::Link { .. } => Do::Invite,
            Write::Resend { .. } => Do::ResendInvitation,
            Write::Revoke { .. } => Do::RevokeInvitation,
        }
    }

    /// The invitation the write is about, for the two on one invitation.
    pub fn invitation(&self) -> Option<&InvitationId> {
        match self {
            Write::Resend { invitation, .. } | Write::Revoke { invitation, .. } => Some(invitation),
            Write::ByEmail { .. } | Write::Link { .. } => None,
        }
    }

    /// The route and its path values.
    pub fn route(&self) -> &'static str {
        match self {
            Write::ByEmail { .. } | Write::Link { .. } => "invitation_create",
            Write::Resend { .. } => "invitation_resend",
            Write::Revoke { .. } => "invitation_revoke",
        }
    }

    /// The request's body.
    pub fn body(&self) -> Option<serde_json::Value> {
        match self {
            Write::ByEmail { id, email, role } => Some(serde_json::json!({
                "id": id, "role": role.as_str(), "email": email,
            })),
            Write::Link { id, role } => Some(serde_json::json!({"id": id, "role": role.as_str()})),
            Write::Resend { sent_count, .. } => Some(serde_json::json!({"sent_count": sent_count})),
            Write::Revoke { .. } => None,
        }
    }
}

/// What the server answered a write with, as the screen needs it: the body, or the refusal,
/// how long it said to wait, and the invitation as it is now (`Current::Invitation`, which
/// every 409 of resend and revoke carries).
#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    Done(serde_json::Value),
    Refused {
        failure: Failure,
        /// `retry_after_ms` of a `rate_limited` refusal.
        retry_after: Option<Millis>,
        /// The refusal's `current`, when it is an invitation.
        current: Option<Box<InvitationView>>,
    },
}

/// What is said after a write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Said {
    pub tone: Tone,
    pub text: String,
}

/// Where the screen's one write is.
#[derive(Clone, Debug, PartialEq, Default)]
pub enum Step {
    #[default]
    Idle,
    /// Sent as request `generation`; busy.
    Sent { write: Write, generation: u64 },
    /// Answered; busy until the list read `read` (made after the answer) is on screen.
    Showing { read: u64, said: Said },
    /// Said; nothing is busy.
    Said(Said),
}

/// A button the server said to wait for: its action, its invitation, until when (the app's
/// clock), and the server's sentence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Held {
    pub action: Do,
    pub invitation: Option<InvitationId>,
    pub until: Millis,
    pub reason: String,
}

/// The person's live feed (`api::me_feed`), as the core says it: live after its `me_ready`, down
/// after its `me_down` or when the core is away. A core older than the feed never says it is
/// live.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum MeLink {
    #[default]
    Down,
    Live,
}

/// The People screen of one team.
#[derive(Clone, Debug, PartialEq)]
pub struct People {
    pub team: TeamId,
    /// `members`, read from the team server through the core.
    pub list: Load<MembersAnswer>,
    /// When the list was last asked for (the app's clock), for the poll.
    pub asked_at: Option<Millis>,
    /// The feed woke the screen while a read was in flight: read once more after it.
    pub again: bool,
    /// The address being typed.
    pub email: String,
    /// The role the next invitation gives.
    pub role: InvitedRole,
    pub step: Step,
    /// Why the address can't be sent, said before anything is sent (`rules::email::fold`).
    pub email_error: Option<String>,
    /// The link invitation made last: its id and secret, shown once, until the screen closes.
    pub link: Option<(InvitationId, String)>,
    /// A create that didn't get an answer it could act on: the same write again keeps its id.
    pub retry: Option<Write>,
    pub held: Option<Held>,
}

impl People {
    pub fn new(team: TeamId) -> People {
        People {
            team,
            list: Load::Idle,
            asked_at: None,
            again: false,
            email: String::new(),
            role: InvitedRole::Member,
            step: Step::Idle,
            email_error: None,
            link: None,
            retry: None,
            held: None,
        }
    }

    /// Whether a write is on its way, or its list isn't on screen yet.
    pub fn busy(&self) -> bool {
        matches!(self.step, Step::Sent { .. } | Step::Showing { .. })
    }

    /// The team's actions in the list on screen.
    fn team_action(&self, action: Do) -> Option<&ActionView> {
        self.list
            .data()?
            .actions
            .iter()
            .find(|a| a.action.known() == Some(action))
    }

    /// An invitation in the list on screen.
    pub fn invitation(&self, id: &InvitationId) -> Option<&InvitationView> {
        self.list.data()?.invitations.iter().find(|i| &i.id == id)
    }

    /// The server's time now: the list's `server_time`, moved on by the app's clock since it
    /// arrived. The server's times are compared with this, never with the app's clock.
    pub fn server_now(&self, now: Millis) -> Option<Millis> {
        let shown = self.list.last()?;
        Some(Millis::from(shown.data.server_time) + (now - shown.at))
    }

    /// Why a button is off now, from the server: its action refused (with its reason), missing
    /// from an answer that should have it, or held by a `rate_limited` answer. `None`: it may be
    /// pressed.
    pub fn refused(
        &self,
        action: Do,
        invitation: Option<&InvitationId>,
        now: Millis,
    ) -> Option<String> {
        if let Some(h) = &self.held
            && h.action == action
            && h.invitation.as_ref() == invitation
            && h.until.is_after(now)
        {
            return Some(h.reason.clone());
        }
        let view = match invitation {
            Some(id) => self
                .invitation(id)?
                .actions
                .iter()
                .find(|a| a.action.known() == Some(action)),
            None => self.team_action(action),
        };
        match view {
            Some(a) if a.allowed => None,
            Some(a) => Some(self.reason(a, invitation, now)),
            None => Some(rules::Refusal::new(rules::Code::NotAllowed).message),
        }
    }

    /// A refused action's sentence. "Send again" refused for its 10 minutes counts down to the
    /// invitation's `resend_after`, in the rules' words.
    fn reason(&self, a: &ActionView, invitation: Option<&InvitationId>, now: Millis) -> String {
        // Only the server's "sent less than 10 minutes ago" counts down; a refusal for
        // another reason (not an admin) is said as it is.
        if a.action.known() == Some(Do::ResendInvitation)
            && a.reason.as_deref() == Some(rules::actions::RESEND_SOON)
            && let Some(wait) = invitation.and_then(|id| self.resend_wait(id, now))
        {
            return rules::words::fill(
                rules::people::RESEND_WAIT,
                &[("wait", &rules::limit::wait_words(wait))],
            );
        }
        a.reason.clone().unwrap_or_default()
    }

    /// How long until an invitation may be sent again, by the server's clock; `None` when it
    /// may be now or never says.
    fn resend_wait(&self, id: &InvitationId, now: Millis) -> Option<Millis> {
        let after = Millis::from(self.invitation(id)?.resend_after?);
        let server_now = self.server_now(now)?;
        after.is_after(server_now).then(|| after - server_now)
    }

    /// Whether the list should be read again now, on the clock:
    ///
    /// - it was last asked [`PEOPLE_POLL_MS`] ago while the feed is down, or
    ///   `api::me_feed::POLL_WHILE_LIVE_MS` ago while it is live;
    /// - an invitation on screen runs out by now, or one whose "Send again" was refused for its
    ///   10 minutes may be sent again by now, and the list was read before that. The server's
    ///   verdict is made when it is read, so it is asked again.
    pub fn due(&self, now: Millis, feed: MeLink) -> bool {
        if self.busy() || self.list.is_waiting() {
            return false;
        }
        let every = match feed {
            MeLink::Down => PEOPLE_POLL_MS,
            MeLink::Live => api::me_feed::POLL_WHILE_LIVE_MS,
        };
        if self
            .asked_at
            .is_some_and(|at| !(at + Millis(every)).is_after(now))
        {
            return true;
        }
        let (Some(shown), Some(server_now)) = (self.list.last(), self.server_now(now)) else {
            return false;
        };
        let read_at = Millis::from(shown.data.server_time);
        let passed = |t: Millis| t.is_after(read_at) && !t.is_after(server_now);
        shown.data.invitations.iter().any(|i| {
            let refused = i
                .actions
                .iter()
                .any(|a| a.action.known() == Some(Do::ResendInvitation) && !a.allowed);
            let resend = refused && i.resend_after.map(Millis::from).is_some_and(passed);
            let runs_out = i.status.known() == Some(InvitationStatus::Open)
                && passed(Millis::from(i.expires_at));
            resend || runs_out
        })
    }

    /// The person's feed says something about this team changed. Returns whether to read the
    /// list now; with a read in flight, it is read once more after that one is answered.
    pub fn wake(&mut self) -> bool {
        if self.list.is_waiting() {
            self.again = true;
            false
        } else {
            true
        }
    }

    /// The list was asked as `generation`.
    pub fn reading(&mut self, generation: u64, now: Millis) {
        self.list = std::mem::take(&mut self.list).request(generation, now);
        self.asked_at = Some(now);
    }

    /// The list's answer for `generation`: an older one is dropped. A write whose answer waits
    /// for a read is said once a read at least that new is on screen, never with an older list.
    /// Returns whether to read again now: the feed woke the screen while this read was out.
    pub fn read(
        &mut self,
        generation: u64,
        result: Result<MembersAnswer, Failure>,
        now: Millis,
    ) -> bool {
        self.list = std::mem::take(&mut self.list).answer(generation, result, now);
        let settled = match &self.list {
            Load::Shown(s) => Some(s.generation),
            Load::Failed { generation, .. } => Some(*generation),
            Load::Idle | Load::Waiting { .. } => None,
        };
        if let Step::Showing { read, .. } = &self.step
            && settled.is_some_and(|g| g >= *read)
            && let Step::Showing { said, .. } = std::mem::take(&mut self.step)
        {
            self.step = Step::Said(said);
        }
        if self.again && settled.is_some() {
            self.again = false;
            return true;
        }
        false
    }

    /// The invitation as a write's answer says it is now (the body of Send again or Revoke, or
    /// a 409's `current`): its row shows it at once while it is listed ([`listed`]), and leaves
    /// the list when it is not. Taken only when the list on screen was asked before the write
    /// (`write`), so it can't be older than the row it replaces. The list read after the answer
    /// follows.
    fn take_current(&mut self, view: &InvitationView, write: u64, now: Millis) {
        let Some(server_now) = self.server_now(now) else {
            return;
        };
        let Some(Shown {
            data, generation, ..
        }) = self.list.last_mut()
        else {
            return;
        };
        if *generation >= write {
            return;
        }
        let at = data.invitations.iter().position(|i| i.id == view.id);
        match (at, listed(view, server_now)) {
            (Some(at), true) => data.invitations[at] = view.clone(),
            (Some(at), false) => {
                data.invitations.remove(at);
            }
            (None, true) => data.invitations.insert(0, view.clone()),
            (None, false) => {}
        }
    }

    pub fn set_email(&mut self, email: String) {
        if self.email != email {
            self.email = email;
            self.email_error = None;
        }
    }

    pub fn set_role(&mut self, role: InvitedRole) {
        self.role = role;
    }

    /// "Invite by email" pressed: the write to send, or `None` when nothing may be sent now.
    /// `fresh` is a new id, used unless this is the same write as one that got no answer.
    pub fn invite_by_email(&mut self, fresh: InvitationId, now: Millis) -> Option<Write> {
        if self.busy() || self.refused(Do::InviteByEmail, None, now).is_some() {
            return None;
        }
        if let Err(r) = rules::email::fold(&self.email) {
            self.email_error = Some(r.message);
            return None;
        }
        let email = self.email.trim().to_owned();
        let id = match &self.retry {
            Some(Write::ByEmail { id, email: e, role }) if *e == email && *role == self.role => {
                id.clone()
            }
            _ => fresh,
        };
        Some(Write::ByEmail {
            id,
            email,
            role: self.role,
        })
    }

    /// "Create an invitation link" pressed.
    pub fn create_link(&mut self, fresh: InvitationId, now: Millis) -> Option<Write> {
        if self.busy() || self.refused(Do::Invite, None, now).is_some() {
            return None;
        }
        let id = match &self.retry {
            Some(Write::Link { id, role }) if *role == self.role => id.clone(),
            _ => fresh,
        };
        Some(Write::Link {
            id,
            role: self.role,
        })
    }

    /// An invitation listed on screen at `now` ([`listed`]): one that ran out has no row.
    fn listed_invitation(&self, id: &InvitationId, now: Millis) -> Option<&InvitationView> {
        let server_now = self.server_now(now)?;
        self.invitation(id).filter(|i| listed(i, server_now))
    }

    /// "Send again" pressed on an invitation: it carries the count of emails on screen.
    pub fn resend(&mut self, invitation: &InvitationId, now: Millis) -> Option<Write> {
        if self.busy()
            || self
                .refused(Do::ResendInvitation, Some(invitation), now)
                .is_some()
        {
            return None;
        }
        let i = self.listed_invitation(invitation, now)?;
        Some(Write::Resend {
            invitation: invitation.clone(),
            sent_count: i.sent_count,
            who: who(i),
        })
    }

    /// "Revoke" pressed on an invitation.
    pub fn revoke(&mut self, invitation: &InvitationId, now: Millis) -> Option<Write> {
        if self.busy()
            || self
                .refused(Do::RevokeInvitation, Some(invitation), now)
                .is_some()
        {
            return None;
        }
        let i = self.listed_invitation(invitation, now)?;
        Some(Write::Revoke {
            invitation: invitation.clone(),
            who: who(i),
        })
    }

    /// The write was sent as request `generation`.
    pub fn sent(&mut self, write: Write, generation: u64) {
        self.step = Step::Sent { write, generation };
    }

    /// The answer to request `generation`, and the list read `read` made after it (0: none
    /// could be made; it is said now). Returns the write it answered, or `None` for an answer
    /// nobody waits for.
    pub fn answered(
        &mut self,
        generation: u64,
        answer: Answer,
        read: u64,
        now: Millis,
    ) -> Option<Write> {
        let Step::Sent {
            write,
            generation: g,
        } = &self.step
        else {
            return None;
        };
        if *g != generation {
            return None;
        }
        let write = write.clone();
        let said = match &answer {
            Answer::Done(body) => self.done(&write, body, generation, now),
            Answer::Refused {
                failure,
                retry_after,
                current,
            } => {
                if let Some(view) = current {
                    self.take_current(view, generation, now);
                }
                if let Some(wait) = retry_after {
                    self.held = Some(Held {
                        action: write.action(),
                        invitation: write.invitation().cloned(),
                        until: now + *wait,
                        reason: failure.message.clone(),
                    });
                }
                refused(&write, failure, current.is_some())
            }
        };
        self.retry = match (&answer, &write) {
            (Answer::Refused { .. }, Write::ByEmail { .. } | Write::Link { .. }) => {
                Some(write.clone())
            }
            _ => None,
        };
        self.step = if read == 0 {
            Step::Said(said)
        } else {
            Step::Showing { read, said }
        };
        Some(write)
    }

    /// What is said once a write succeeded; what the person typed is cleared, a link kept to
    /// show once. Send again and Revoke answer with the invitation as it is now, which its row
    /// takes at once: a new time to run out, or no row.
    fn done(
        &mut self,
        write: &Write,
        body: &serde_json::Value,
        generation: u64,
        now: Millis,
    ) -> Said {
        let ok = |text: String| Said {
            tone: Tone::Ok,
            text,
        };
        let Ok(view) = serde_json::from_value::<One<InvitationView>>(body.clone()).map(|o| o.view)
        else {
            return Said {
                tone: Tone::Warn,
                text: "The server's answer couldn't be read. Reading the list again.".into(),
            };
        };
        if write.invitation() == Some(&view.id) {
            self.take_current(&view, generation, now);
        }
        match write {
            Write::ByEmail { email, .. } => {
                self.email.clear();
                self.email_error = None;
                ok(rules::words::fill(
                    rules::people::INVITED_LINE,
                    &[
                        ("email", view.email_display.as_deref().unwrap_or(email)),
                        ("role", &role_word(&view)),
                        ("ago", "just now"),
                    ],
                ))
            }
            Write::Link { .. } => match view.secret.clone() {
                Some(secret) => {
                    self.link = Some((view.id.clone(), secret));
                    ok(format!(
                        "Made an invitation link: anyone who opens it joins as {}. It is shown only now; copy it and send it yourself.",
                        role_word(&view)
                    ))
                }
                None => Said {
                    tone: Tone::Warn,
                    text: "The invitation was made, but the server sent no link. Revoke it and make another.".into(),
                },
            },
            Write::Resend { who, .. } => ok(format!("Sent again to {who}. The earlier link stops working.")),
            Write::Revoke { who, .. } => ok(format!("Revoked the invitation for {who}.")),
        }
    }
}

/// How often the People screen is read again while the person's live feed is down. While it is
/// live, only every `api::me_feed::POLL_WHILE_LIVE_MS`.
pub const PEOPLE_POLL_MS: i64 = 10_000;

/// Why nothing can be sent while the core is away.
pub const NO_CORE: &str = "Can't reach rondun's background process.";

/// What is said when a write was refused or got no answer: the server's sentence, never more.
/// A 409 that carries the invitation says what happened to it already
/// (`rules::people::invitation_refusal`); one without says the list shows how it is now.
fn refused(write: &Write, f: &Failure, carries_invitation: bool) -> Said {
    let none_made = matches!(write, Write::ByEmail { .. } | Write::Link { .. });
    if f.status == 0 || f.code.as_deref() == Some("no_answer") {
        return Said {
            tone: Tone::Warn,
            text: if none_made {
                "The server didn't answer, so the invitation may or may not have been made. Reading the list again; trying again doesn't make a second one.".into()
            } else {
                "The server didn't answer, so this may or may not have happened. Reading the list again.".into()
            },
        };
    }
    let conflict = f.status == 409;
    Said {
        tone: if conflict { Tone::Warn } else { Tone::Stop },
        text: if conflict && !carries_invitation {
            format!("{} The list below shows how it is now.", f.message)
        } else {
            f.message.clone()
        },
    }
}

/// An invitation's status at the server's `now`: as it was read, and an open one runs out once
/// its `expires_at` is not after `server_now` (`rules::people::invitation_status`). `None` for a
/// status this app doesn't know.
fn status_at(i: &InvitationView, server_now: Millis) -> Option<InvitationStatus> {
    let state = match i.status.known()? {
        InvitationStatus::Open | InvitationStatus::Expired => InvitationState::Open,
        InvitationStatus::Accepted => InvitationState::Accepted,
        InvitationStatus::Revoked => InvitationState::Revoked,
    };
    Some(rules::people::invitation_status(
        state,
        Millis::from(i.expires_at),
        server_now,
    ))
}

/// Whether an invitation has a row at the server's `now`: only an open one with time left
/// (`rules::people::invitation_listed`). The server lists no other; an older one may, and one
/// read open runs out while it is on screen.
pub fn listed(i: &InvitationView, server_now: Millis) -> bool {
    status_at(i, server_now).is_some_and(rules::people::invitation_listed)
}

/// Who an invitation is for: its address, or "Invitation link".
pub fn who(i: &InvitationView) -> String {
    i.email_display
        .clone()
        .unwrap_or_else(|| "Invitation link".into())
}

/// The role an invitation gives, in small letters as `INVITED_LINE` writes it.
fn role_word(i: &InvitationView) -> String {
    i.role
        .known()
        .map_or_else(|| i.role.as_str().to_owned(), |r| r.label().to_lowercase())
}

/// "4 min ago", or "just now" under a minute.
fn ago(now: Millis, at: Millis) -> String {
    if now - at < Millis::MINUTE {
        "just now".into()
    } else {
        format!("{} ago", length(now - at))
    }
}

// ---- What the view is given ----

/// A button: its words, whether it may be pressed, and why not.
#[derive(Clone, Debug, PartialEq, Eq, Default, HotValue)]
pub struct ButtonProps {
    pub label: String,
    pub enabled: bool,
    /// The server's reason, when it may not.
    pub reason: Option<String>,
}

/// One member.
#[derive(Clone, Debug, PartialEq, Eq, Default, HotValue)]
pub struct MemberRowProps {
    pub email: Option<String>,
    pub name: String,
    pub role: String,
    /// This is the person signed in on this computer.
    pub you: bool,
}

/// One open invitation with time left ([`listed`]).
#[derive(Clone, Debug, PartialEq, Eq, Default, HotValue)]
pub struct InvitationRowProps {
    pub id: String,
    /// The address, or "Invitation link".
    pub who: String,
    pub role: String,
    /// "Sending", "Sent", "Couldn't send", for one by email.
    pub mail: Option<String>,
    pub mail_tone: Option<Tone>,
    /// "sent 4 min ago", for one by email.
    pub sent: Option<String>,
    /// "Runs out in 5 hours", "Runs out on Tue 15 Dec at 07:00"
    /// (`rules::people::invitation_runs_out_line`: the time left by the server's clock, the day
    /// and hour on the local one).
    pub runs_out: String,
    /// "Opened 3 min ago" or "Not opened yet" (`rules::people::invitation_opened_line`).
    pub opened: Option<String>,
    /// "Send again", for one by email.
    pub resend: Option<ButtonProps>,
    /// "Revoke".
    pub revoke: Option<ButtonProps>,
}

/// The form that invites by email.
#[derive(Clone, Debug, PartialEq, Eq, Default, HotValue)]
pub struct EmailFormProps {
    pub email: String,
    pub error: Option<String>,
    pub send: ButtonProps,
}

/// The People screen.
#[derive(Clone, Debug, PartialEq, Default, HotValue)]
pub struct PeopleProps {
    pub team: String,
    /// Grey rows until the first answer.
    pub loading: bool,
    /// The list couldn't be read, and nothing was read before.
    pub failed: Option<String>,
    /// The last read failed, and an older list is shown.
    pub stale: Option<String>,
    pub members: Vec<MemberRowProps>,
    pub invitations: Vec<InvitationRowProps>,
    /// Shown only when the server offers `invite_by_email`.
    pub by_email: Option<EmailFormProps>,
    pub link: ButtonProps,
    /// The role the next invitation gives: "member" or "admin".
    pub role: String,
    /// The two roles an invitation gives, value and label.
    pub roles: Vec<(String, String)>,
    /// The link invitation just made, shown once with Copy.
    pub new_link: Option<String>,
    pub said: Option<(Tone, String)>,
    pub busy: bool,
    /// The team's People page in the web app, where roles are changed and members removed.
    pub web_url: Option<String>,
}

impl People {
    /// What the screen shows at `now`. `team`: the team's name; `me`: the person signed in;
    /// `web`: the web app's origin; `writable`: the core takes writes now; `offset`: the local
    /// clock's, for when an invitation runs out.
    pub fn props(
        &self,
        team: &str,
        me: Option<&api::UserId>,
        web: Option<&str>,
        writable: bool,
        now: Millis,
        offset: crate::clock::Offset,
    ) -> PeopleProps {
        let button = |label: &str, action: Do, invitation: Option<&InvitationId>| {
            let reason = if writable {
                self.refused(action, invitation, now)
            } else {
                Some(NO_CORE.to_owned())
            };
            ButtonProps {
                label: label.to_owned(),
                enabled: reason.is_none() && !self.busy(),
                reason,
            }
        };
        let mut p = PeopleProps {
            team: team.to_owned(),
            role: self.role.as_str().to_owned(),
            roles: <InvitedRole as ClosedList>::ALL
                .iter()
                .rev()
                .map(|r| (r.as_str().to_owned(), r.label().to_owned()))
                .collect(),
            busy: self.busy(),
            web_url: web.map(|w| {
                format!(
                    "{}/t/{}/people",
                    w.trim_end_matches('/'),
                    self.team.as_str()
                )
            }),
            // Said with the list read after it, never before it.
            said: match &self.step {
                Step::Said(said) => Some((said.tone, said.text.clone())),
                Step::Idle | Step::Sent { .. } | Step::Showing { .. } => None,
            },
            new_link: match (&self.link, web) {
                (Some((id, secret)), Some(w)) => {
                    Some(rules::people::invitation_url(w, id.as_str(), secret))
                }
                _ => None,
            },
            ..PeopleProps::default()
        };
        let Some(data) = self.list.data() else {
            match self.list.failure() {
                Some(f) => p.failed = Some(f.message.clone()),
                None => p.loading = true,
            }
            return p;
        };
        p.stale = self.list.failure().map(|f| f.message.clone());
        let server_now = self.server_now(now).unwrap_or(now);
        p.members = data
            .members
            .iter()
            .map(|m| MemberRowProps {
                name: m.person.name.clone(),
                email: m.email_display.clone(),
                role: m
                    .role
                    .known()
                    .map_or_else(|| m.role.as_str().to_owned(), |r| r.label().to_owned()),
                you: me == Some(&m.person.id),
            })
            .collect();
        p.invitations = data
            .invitations
            .iter()
            .filter_map(|i| {
                // Only an open invitation with time left has a row.
                let status = status_at(i, server_now)?;
                if !rules::people::invitation_listed(status) {
                    return None;
                }
                let runs_out = rules::people::invitation_runs_out_line(
                    status,
                    Millis::from(i.expires_at),
                    server_now,
                    offset.0,
                )?;
                let has = |action: Do| i.actions.iter().any(|a| a.action.known() == Some(action));
                let mail = i.mail.as_ref().map(|m| {
                    (
                        m.known()
                            .map_or_else(|| m.as_str().to_owned(), |s| s.label().to_owned()),
                        match m.known() {
                            Some(MailState::Sent) => Tone::Ok,
                            Some(MailState::Pending) => Tone::Wait,
                            Some(MailState::Failed) => Tone::Stop,
                            None => Tone::Off,
                        },
                    )
                });
                Some(InvitationRowProps {
                    id: i.id.as_str().to_owned(),
                    who: who(i),
                    role: i
                        .role
                        .known()
                        .map_or_else(|| i.role.as_str().to_owned(), |r| r.label().to_owned()),
                    mail_tone: mail.as_ref().map(|(_, t)| *t),
                    mail: mail.map(|(m, _)| m),
                    sent: i
                        .sent_at
                        .map(|at| format!("sent {}", ago(server_now, Millis::from(at)))),
                    runs_out,
                    resend: has(Do::ResendInvitation).then(|| {
                        button(
                            Do::ResendInvitation.label(),
                            Do::ResendInvitation,
                            Some(&i.id),
                        )
                    }),
                    opened: rules::people::invitation_opened_line(
                        status,
                        i.opened_at
                            .map(|at| ago(server_now, Millis::from(at)))
                            .as_deref(),
                    ),
                    revoke: Some(button(
                        Do::RevokeInvitation.label(),
                        Do::RevokeInvitation,
                        Some(&i.id),
                    )),
                })
            })
            .collect();
        // An older server lists no `invite_by_email`, and would ignore an address.
        p.by_email = self.team_action(Do::InviteByEmail).map(|_| EmailFormProps {
            email: self.email.clone(),
            error: self.email_error.clone(),
            send: button(Do::InviteByEmail.label(), Do::InviteByEmail, None),
        });
        p.link = button(Do::Invite.label(), Do::Invite, None);
        p
    }
}
