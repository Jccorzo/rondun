//! The People screen in the app: opening it, reading `members` through the core, sending its
//! writes and reading the list again after each answer. The screen's own state and words are
//! `crate::people`.

use api::TeamId;
use api::local::AccountAnswer;
use rules::Millis;

use super::{AppModel, Out, Screen, Section, Target};
use crate::load::Failure;
use crate::people::{Answer, People, PeopleProps, Write};

impl AppModel {
    /// Opens a team's People screen and reads its list. Back goes to where it was opened from.
    pub(super) fn open_people(&mut self, out: &mut Vec<Out>, team: TeamId, now: Millis) {
        self.team_menu_open = false;
        let back = match &self.screen {
            Screen::Section(s) => *s,
            Screen::People(back) => *back,
            _ => Section::Now,
        };
        // A screen opened again starts afresh: a link made before isn't shown twice.
        let same = matches!(self.screen, Screen::People(_))
            && self.people.as_ref().is_some_and(|p| p.team == team);
        if !same {
            self.people = Some(People::new(team));
        }
        self.screen = Screen::People(back);
        self.read_members(out, now);
    }

    /// Reads the open team's people and invitations; the generation, or 0 when none is open.
    pub(super) fn read_members(&mut self, out: &mut Vec<Out>, now: Millis) -> u64 {
        let Some(team) = self.people.as_ref().map(|p| p.team.clone()) else {
            return 0;
        };
        let g = self.ask(
            out,
            Target::Members(team.clone()),
            "members",
            &[team.as_str()],
            None,
        );
        if let Some(p) = self.people.as_mut() {
            p.reading(g, now);
        }
        g
    }

    /// Sends a write the screen allowed.
    pub(super) fn send_people(&mut self, out: &mut Vec<Out>, write: Option<Write>) {
        let (Some(write), Some(team)) = (write, self.people.as_ref().map(|p| p.team.clone()))
        else {
            return;
        };
        // Its buttons are off while the core is away: nothing is queued to go later.
        if !self.connection.may_write() {
            return;
        }
        let values: Vec<&str> = match write.invitation() {
            Some(i) => vec![i.as_str()],
            None => vec![team.as_str()],
        };
        let g = self.ask(
            out,
            Target::PeopleWrite(team.clone()),
            write.route(),
            &values,
            write.body(),
        );
        if let Some(p) = self.people.as_mut() {
            p.sent(write, g);
        }
    }

    /// The list's answer. An answer for a team whose screen closed is dropped.
    pub(super) fn members_answered(
        &mut self,
        id: u64,
        team: &TeamId,
        result: Result<api::requests::MembersAnswer, Failure>,
        now: Millis,
    ) {
        if let Some(p) = self.people.as_mut().filter(|p| &p.team == team) {
            p.read(id, result, now);
        }
    }

    /// A write's answer: said once the list read after it is on screen. With no connection
    /// nothing can be read, and it is said at once.
    pub(super) fn people_answered(
        &mut self,
        out: &mut Vec<Out>,
        id: u64,
        team: &TeamId,
        answer: Answer,
        now: Millis,
    ) {
        let waits = self.people.as_ref().is_some_and(|p| {
            &p.team == team
                && matches!(p.step, crate::people::Step::Sent { generation, .. } if generation == id)
        });
        if !waits {
            return;
        }
        let read = if self.connection.may_write() {
            self.read_members(out, now)
        } else {
            0
        };
        if let Some(p) = self.people.as_mut() {
            p.answered(id, answer, read, now);
        }
    }

    /// Every second: reads the list again when an invitation may be sent again by now.
    pub(super) fn people_tick(&mut self, out: &mut Vec<Out>, now: Millis) {
        if matches!(self.screen, Screen::People(_))
            && self.connection.may_write()
            && self.people.as_ref().is_some_and(|p| p.due(now))
        {
            self.read_members(out, now);
        }
    }

    /// The People screen's props.
    pub fn people_props(&self, now: Millis) -> PeopleProps {
        let Some(p) = &self.people else {
            return PeopleProps::default();
        };
        let me = self.account.signed_in();
        let team = me
            .and_then(|m| m.teams.iter().find(|t| t.id == p.team))
            .map_or_else(|| p.team.as_str().to_owned(), |t| t.name.clone());
        let web = match &self.account.last {
            crate::account::Last::Read(
                AccountAnswer::SignedIn { server, .. } | AccountAnswer::NoAnswer { server, .. },
            ) => Some(crate::account::web_origin(server)),
            _ => None,
        };
        let mut props = p.props(
            &team,
            me.map(|m| &m.person.id),
            web.as_deref(),
            self.connection.may_write(),
            now,
        );
        props.back_label = match &self.screen {
            Screen::People(Section::History) => "← History",
            Screen::People(Section::Plans) => "← Plans",
            Screen::People(Section::Files) => "← Projects",
            Screen::People(Section::Tools) => "← Tools",
            Screen::People(Section::Settings) => "← Settings",
            _ => "← Sessions",
        }
        .into();
        props
    }
}
