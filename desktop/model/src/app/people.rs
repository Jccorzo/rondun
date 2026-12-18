//! The People screen in the app: opening it, reading `members` through the core, sending its
//! writes and reading the list again after each answer, when the person's live feed says the
//! team changed, and on the clock. The screen's own state and words are `crate::people`.
//! "Invite people…" in the team menu is here too.

use api::TeamId;
use api::local::AccountAnswer;
use rules::Millis;

use super::{AppModel, Out, Screen, Section, Target};
use crate::load::Failure;
use crate::people::{Answer, MeLink, People, PeopleProps, Write};
use crate::props::{InviteChoiceProps, InviteMenuProps};
use rules::actions::{Action as Do, Actor, Surface, TeamFacts};
use rules::email::EmailService;

impl AppModel {
    /// Refresh once per team when the account or repository list changes, never per session.
    pub(super) fn refresh_agent_team_sizes(
        &mut self,
        out: &mut Vec<Out>,
        repos: &[api::RepositoryId],
        now: Millis,
    ) {
        let Some(me) = self.account.signed_in() else {
            return;
        };
        let teams: std::collections::BTreeSet<_> = repos
            .iter()
            .filter_map(|repo| self.repo_team(repo))
            .filter(|id| me.teams.iter().any(|t| t.id == *id && !t.is_personal))
            .collect();
        self.agent_team_sizes.retain(|id, _| teams.contains(id));
        for team in teams {
            let size = self.agent_team_sizes.entry(team.clone()).or_default();
            if size.is_waiting()
                || self
                    .people
                    .as_ref()
                    .is_some_and(|p| p.team == team && p.list.is_waiting())
            {
                continue;
            }
            let id = self.ask(
                out,
                Target::AgentMembers(team.clone()),
                "members",
                &[team.as_str()],
                None,
            );
            let size = self.agent_team_sizes.entry(team).or_default();
            *size = std::mem::take(size).request(id, now);
        }
    }

    /// Anyone in a shared team can see its directory, even without permission to invite.
    pub(crate) fn directory_team(&self) -> Option<&TeamId> {
        let mut teams = self
            .account
            .signed_in()?
            .teams
            .iter()
            .filter(|t| !t.is_personal);
        match &self.workspace_filter {
            super::WorkspaceFilter::Team(id) => teams.find(|t| &t.id == id).map(|t| &t.id),
            super::WorkspaceFilter::LocalOnly => None,
            super::WorkspaceFilter::All => {
                let first = teams.next()?;
                teams.next().is_none().then_some(&first.id)
            }
        }
    }

    pub(super) fn follow_people_workspace(&mut self, out: &mut Vec<Out>) {
        if let Screen::People(back) = self.screen {
            if let Some(team) = self.directory_team().cloned() {
                self.open_people(out, team, self.now);
            } else {
                self.people = None;
                self.screen = Screen::Section(back);
            }
        }
    }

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

    /// The list's answer. An answer for a team whose screen closed is dropped. A wake that came
    /// while it was out reads once more.
    pub(super) fn members_answered(
        &mut self,
        out: &mut Vec<Out>,
        id: u64,
        team: &TeamId,
        result: Result<api::requests::MembersAnswer, Failure>,
        now: Millis,
    ) {
        // A newer People read also updates the sidebar, even if an older request is in flight.
        if let Ok(answer) = &result
            && let Some(size) = self.agent_team_sizes.get_mut(team)
            && id > size.generation()
        {
            *size = std::mem::take(size)
                .request(id, now)
                .answer(id, Ok(answer.members.len()), now);
        }
        let again = self
            .people
            .as_mut()
            .filter(|p| &p.team == team)
            .is_some_and(|p| p.read(id, result, now));
        if again && self.connection.may_write() {
            self.read_members(out, now);
        }
    }

    /// The person's feed says `team` changed (`None`: the stream opened, anything may have): the
    /// open People screen of that team is read again, now or after the read in flight.
    pub(super) fn wake_people(&mut self, out: &mut Vec<Out>, team: Option<&TeamId>, now: Millis) {
        if !matches!(self.screen, Screen::People(_)) || !self.connection.may_write() {
            return;
        }
        let read = self
            .people
            .as_mut()
            .filter(|p| team.is_none_or(|t| &p.team == t))
            .is_some_and(People::wake);
        if read {
            self.read_members(out, now);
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

    /// Every second: reads the list again when it is due ([`People::due`]).
    pub(super) fn people_tick(&mut self, out: &mut Vec<Out>, now: Millis) {
        if matches!(self.screen, Screen::People(_))
            && self.connection.may_write()
            && self.people.as_ref().is_some_and(|p| p.due(now, self.me))
        {
            self.read_members(out, now);
        }
    }

    /// Whether the person's live feed is open now.
    pub fn me_live(&self) -> bool {
        self.me == MeLink::Live
    }

    /// "Invite people…" in the team menu. In a chosen team it opens that team's People screen,
    /// which says what may be done there. In All workspaces it offers the teams where the
    /// person may invite (`rules::actions::team_actions`, as the desktop app): the one at once,
    /// several after asking which, and none with the reason. `None`: not offered.
    pub(crate) fn invite_menu(&self, chosen: Option<&TeamId>) -> Option<InviteMenuProps> {
        let me = self.account.signed_in()?;
        if let Some(team) = chosen {
            return Some(InviteMenuProps {
                team: Some(team.as_str().to_owned()),
                ..InviteMenuProps::default()
            });
        }
        // Whether a link may be made there, by the server's own rule, before it is asked.
        let verdict = |t: &api::views::TeamView| {
            let actor = Actor {
                surface: Surface::App,
                role: t.role.known(),
                is_holders_person: false,
                is_sender: false,
            };
            let facts = TeamFacts {
                is_personal: t.is_personal,
                email: EmailService::On,
            };
            rules::actions::team_actions(&actor, facts)
                .into_iter()
                .find(|a| a.action == Do::Invite)
        };
        let mut choices: Vec<InviteChoiceProps> = Vec::new();
        // Why not, from a shared team first, else from the person's own workspace.
        let mut shared_reason = None;
        let mut own_reason = None;
        for t in &me.teams {
            match verdict(t) {
                Some(a) if a.allowed => choices.push(InviteChoiceProps {
                    id: t.id.as_str().to_owned(),
                    name: t.name.clone(),
                }),
                Some(a) if t.is_personal => own_reason = own_reason.or(a.reason),
                Some(a) => shared_reason = shared_reason.or(a.reason),
                None => {}
            }
        }
        if me.teams.is_empty() {
            return None;
        }
        Some(match choices.len() {
            0 => InviteMenuProps {
                reason: shared_reason.or(own_reason).map(str::to_owned),
                ..InviteMenuProps::default()
            },
            1 => InviteMenuProps {
                team: choices.pop().map(|c| c.id),
                ..InviteMenuProps::default()
            },
            _ => InviteMenuProps {
                asking: self.invite_asking && self.team_menu_open,
                choices,
                ..InviteMenuProps::default()
            },
        })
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
        p.props(
            &team,
            me.map(|m| &m.person.id),
            web.as_deref(),
            self.connection.may_write(),
            now,
            self.offset,
        )
    }
}
