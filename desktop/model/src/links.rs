//! Links between sessions, on the desktop: the question on a session whose work may have gone on
//! in another one, the picker that links two sessions by hand, and the lines that say where work
//! went on and where it came from. The states, the reasons and the words are
//! `rules::session_link`'s; what may be linked is decided by the core.

use api::SessionId;
use api::local::{
    LinkChoice, LinkChoices, LinkDecision, LinkEnd, LinkSuggestion, LocalPlanView, SessionLink,
    SessionLinks,
};
use api::requests::One;
use hot_ui::HotValue;
use rules::session::Agent;
use rules::session_link::{self as words, LinkReason, LinkState};
pub use rules::settings::{LINK_QUESTIONS_LABEL, LINK_QUESTIONS_NOTE};
use rules::{ClosedList, Millis};

use crate::app::{AppModel, Msg, Out, Screen, Section, Target};
use crate::clock::when;
use crate::load::{Failure, Load};
use crate::now::{Row, agent_name, went_on_in};
use crate::props::Action;
use crate::sessions::AnswerProps;
use crate::undo::{Done, UndoEvent};
use crate::work::{Continue, ContinueMove};

/// At most this many sessions the work came from are named on one session.
const CAME_FROM_SHOWN: usize = 3;

/// The one picker that links two sessions, open for `session`.
#[derive(Clone, Debug, PartialEq)]
pub struct LinkPicker {
    pub session: SessionId,
    pub choices: Load<LinkChoices>,
    /// The session chosen, and whether the work went on there (or came from there). Nothing is
    /// chosen for the person.
    pub picked: Option<(bool, SessionId)>,
    /// Why the last link asked for here wasn't made.
    pub failed: Option<String>,
}

/// A decision sent and not answered yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkSent {
    /// The session it was given on: a failure is said there.
    pub on: SessionId,
    pub decision: LinkDecision,
}

/// One line of a session: where its work went on, or where it came from.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct LinkLineProps {
    pub id: String,
    pub agent_word: String,
    /// "Continued in Codex", "Continued from Claude Code".
    pub text: String,
    /// The other session's title, and when the first one stopped.
    pub detail: String,
    /// [Open that session].
    pub open: AnswerProps,
    /// [Remove link].
    pub remove: AnswerProps,
}

/// "Did you continue in Codex?", with why rondun asks and the answers.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct LinkAskProps {
    pub question: String,
    /// "Codex worked on the same plan after this session stopped."; empty when several fit.
    pub reason: String,
    /// The other session's title and when it did that; empty when several fit.
    pub detail: String,
    pub answers: Vec<AnswerProps>,
}

/// What a session shows about links: beside the list, and on its own screen.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct LinkProps {
    pub lines: Vec<LinkLineProps>,
    pub ask: Option<LinkAskProps>,
    /// [Link existing session]; `None` while the question has its own button for it.
    pub offer: Option<AnswerProps>,
    /// Why the last answer given here didn't happen.
    pub failed: Option<String>,
}

/// One session in the picker.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct LinkRowProps {
    pub session: String,
    pub agent_word: String,
    pub title: String,
    /// "Codex · Working · last work 14:02 · /Users/ana/shop".
    pub meta: String,
    /// "Worked on the same plan": why rondun would ask about it.
    pub reason: Option<String>,
    pub picked: bool,
    pub action: Action,
    pub spoken: String,
}

/// One of the picker's two lists.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct LinkListProps {
    /// "Continued in" or "Continued from".
    pub heading: String,
    pub rows: Vec<LinkRowProps>,
}

/// The picker.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct LinkPickerProps {
    /// "Link existing session".
    pub title: String,
    /// The title of the session it is open for.
    pub session: String,
    pub loading: bool,
    pub lists: Vec<LinkListProps>,
    /// Said instead of the lists when both are empty.
    pub empty: Option<String>,
    /// What a link does, and for a team's repository who sees it.
    pub what: Vec<String>,
    /// "Link sessions".
    pub button: String,
    pub can_send: bool,
    pub busy: bool,
    pub failed: Option<String>,
}

/// The title of a link's other end; its tool's name when it has none.
fn title_of(end: &LinkEnd) -> String {
    end.title.clone().unwrap_or_else(|| agent_name(&end.agent))
}

fn button(id: String, label: &str, primary: bool, action: Action, enabled: bool) -> AnswerProps {
    AnswerProps {
        id,
        label: label.into(),
        key: String::new(),
        primary,
        agent_word: None,
        action,
        enabled,
    }
}

fn decide(on: &SessionId, d: LinkDecision) -> Action {
    Action::DecideLink {
        on: on.0.clone(),
        from: d.from.0,
        to: d.to.0,
        stopped_at: d.stopped_at.0,
        decision: d.decision.0.as_str().into(),
    }
}

/// The question about one session, with [Link sessions].
fn ask_one(
    on: &SessionId,
    this: Option<Agent>,
    s: &LinkSuggestion,
    enabled: bool,
    at: &str,
) -> LinkAskProps {
    let reason = s.reason.known();
    let other = s.to.agent.known();
    let linked = LinkDecision {
        from: s.from.clone(),
        to: s.to.session.clone(),
        stopped_at: s.stopped_at,
        back_at: None,
        decision: LinkState::Linked.into(),
        plan: None,
    };
    LinkAskProps {
        question: match (other, this) {
            (Some(other), Some(this)) => words::ask(other, this, reason),
            _ => words::ASK_WHICH.into(),
        },
        reason: match (reason, other) {
            (Some(reason), Some(other)) => reason.line(other),
            _ => String::new(),
        },
        detail: format!("{} · {at}", title_of(&s.to)),
        answers: vec![button(
            "link-yes".into(),
            words::LINK_SESSIONS,
            true,
            decide(on, linked),
            enabled,
        )],
    }
}

impl AppModel {
    /// This machine's links, as the core last said; `None` for a core that doesn't know them.
    pub fn session_links(&self) -> Option<&SessionLinks> {
        self.sessions_summary.data()?.links.as_ref()
    }

    /// The links, for a session that may have some: the person's own, on this machine.
    fn links_of(&self, r: &Row) -> Option<&SessionLinks> {
        self.session_links()
            .filter(|l| r.person.is_none() && r.session_view.machine.id == l.machine)
    }

    fn suggestions_for<'a>(
        links: &'a SessionLinks,
        session: &'a SessionId,
    ) -> impl Iterator<Item = &'a LinkSuggestion> {
        links.suggestions.iter().filter(move |s| &s.from == session)
    }

    /// Whether the person said that the work on this plan went on in this session, which didn't
    /// make the plan.
    pub(crate) fn came_by_link(&self, plan: &LocalPlanView, session: &SessionId) -> bool {
        let had_it = |id: &SessionId| plan.turns.iter().any(|t| &t.session == id);
        plan.turns.first().is_some_and(|t| &t.session != session)
            && self.session_links().is_some_and(|l| {
                let mut links = l.links.iter();
                // The turn began with the link. The first session may be on another plan since,
                // in a new session of its conversation that this plan doesn't name.
                let began = |l: &SessionLink| {
                    let mut turns = plan.turns.iter();
                    turns.any(|t| &t.session == session && t.at == l.stopped_at)
                };
                links.any(|l| &l.to.session == session && (had_it(&l.from.session) || began(l)))
            })
    }

    /// The short question on the row of a session that has one.
    pub(crate) fn link_mark(&self, r: &Row) -> Option<String> {
        Self::suggestions_for(self.links_of(r)?, &r.session)
            .next()
            .map(|_| words::ASK_WHICH.to_owned())
    }

    /// A decision about this session is on its way.
    fn link_busy(&self, session: &SessionId) -> bool {
        self.link_sent
            .values()
            .any(|s| &s.decision.from == session || &s.decision.to == session)
    }

    /// What a session shows about links.
    pub(crate) fn link_props(&self, r: &Row, now: Millis) -> Option<LinkProps> {
        let links = self.links_of(r)?;
        let on = &r.session;
        let this = r.session_view.agent.known();
        let enabled = self.connection.may_write() && !self.link_busy(on);
        let at = |t: api::Time| when(t.into(), now, self.offset);
        // The work may have gone there and come back: two lines name one session, and each has
        // buttons of its own.
        let line = |id: &str, text: String, end: &LinkEnd, l: &SessionLink| LinkLineProps {
            id: format!("link-{id}-{}", end.session.0),
            agent_word: end.agent.as_str().to_owned(),
            text,
            detail: format!("{} · {}", title_of(end), at(l.stopped_at)),
            open: button(
                format!("link-{id}-open-{}", end.session.0),
                words::OPEN_IT,
                false,
                Action::OpenWork(end.session.0.clone()),
                true,
            ),
            remove: button(
                format!("link-{id}-remove-{}", end.session.0),
                rules::actions::Action::RemoveLink.label(),
                false,
                decide(
                    on,
                    LinkDecision {
                        from: l.from.session.clone(),
                        to: l.to.session.clone(),
                        stopped_at: l.stopped_at,
                        back_at: None,
                        decision: LinkState::Dismissed.into(),
                        plan: None,
                    },
                ),
                enabled,
            ),
        };
        let mut lines: Vec<LinkLineProps> = Vec::new();
        if let Some(l) = &r.continued {
            lines.push(line("to", went_on_in(l), &l.to, l));
        }
        // The newest link from each session the work came from, those of the past too.
        let mut from: Vec<&SessionLink> = Vec::new();
        for l in links.links.iter().filter(|l| &l.to.session == on) {
            if from.len() < CAME_FROM_SHOWN && from.iter().all(|x| x.from.session != l.from.session)
            {
                from.push(l);
            }
        }
        for l in from {
            let text = match (l.from.agent.known(), this) {
                (Some(from), Some(this)) => words::continued_from(from, this),
                _ => format!("{} {}", words::CAME_FROM, agent_name(&l.from.agent)),
            };
            lines.push(line("from", text, &l.from, l));
        }
        let asks: Vec<&LinkSuggestion> = Self::suggestions_for(links, on).collect();
        let choose = |label: &str, primary: bool| {
            button(
                "link-choose".into(),
                label,
                primary,
                Action::OpenLinks(on.0.clone()),
                enabled,
            )
        };
        let dismiss = button(
            "link-dismiss".into(),
            words::DISMISS,
            false,
            Action::DismissLinks(on.0.clone()),
            enabled,
        );
        let ask = match asks.as_slice() {
            [] => None,
            [s] => {
                let mut one = ask_one(on, this, s, enabled, &at(s.at));
                one.answers.push(choose(words::CHOOSE_ANOTHER, false));
                one.answers.push(dismiss);
                Some(one)
            }
            _ => Some(LinkAskProps {
                question: words::ASK_WHICH.into(),
                reason: String::new(),
                detail: String::new(),
                answers: vec![choose(words::CHOOSE_ONE, true), dismiss],
            }),
        };
        let offer = ask.is_none().then(|| {
            button(
                "link-existing".into(),
                words::LINK_EXISTING,
                false,
                Action::OpenLinks(on.0.clone()),
                enabled,
            )
        });
        Some(LinkProps {
            lines,
            ask,
            offer,
            failed: self
                .link_failed
                .as_ref()
                .filter(|(s, _)| s == on)
                .map(|(_, why)| why.clone()),
        })
    }

    /// [Link existing session], [Choose another session] or [Choose session].
    pub(crate) fn open_links(&mut self, out: &mut Vec<Out>, session: SessionId, now: Millis) {
        if !self.connection.may_write() || self.session_links().is_none() {
            return;
        }
        self.team_menu_open = false;
        self.link_failed = None;
        self.link_picker = Some(LinkPicker {
            session,
            choices: Load::Idle,
            picked: None,
            failed: None,
        });
        self.read_link_choices(out, now);
    }

    /// Reads what the open picker lists.
    pub(crate) fn read_link_choices(&mut self, out: &mut Vec<Out>, now: Millis) {
        let Some(session) = self.link_picker.as_ref().map(|p| p.session.clone()) else {
            return;
        };
        let g = self.ask(
            out,
            Target::LinkChoices(session.clone()),
            "local_session_links",
            &[session.0.as_str()],
            None,
        );
        if let Some(p) = &mut self.link_picker {
            p.choices = std::mem::take(&mut p.choices).request(g, now);
        }
    }

    pub(crate) fn link_choices_answered(
        &mut self,
        id: u64,
        session: &SessionId,
        result: Result<One<LinkChoices>, Failure>,
        now: Millis,
    ) {
        let Some(p) = self.link_picker.as_mut().filter(|p| &p.session == session) else {
            return;
        };
        p.choices = std::mem::take(&mut p.choices).answer(id, result.map(|o| o.view), now);
        // A session that is no longer offered is no longer chosen.
        if p.picked.is_some() && p.picked_choice().is_none() {
            p.picked = None;
        }
    }

    /// [Link sessions] in the picker.
    pub(crate) fn send_picked_link(&mut self, out: &mut Vec<Out>) {
        let Some(p) = &self.link_picker else {
            return;
        };
        let on = p.session.clone();
        let Some((went_on, c)) = p.picked_choice() else {
            return;
        };
        let other = c.other.session.clone();
        let (from, to) = if went_on {
            (on.clone(), other)
        } else {
            (other, on.clone())
        };
        let decision = LinkDecision {
            from,
            to,
            stopped_at: c.stopped_at,
            back_at: None,
            decision: LinkState::Linked.into(),
            plan: None,
        };
        self.decide_link(out, on, decision);
    }

    /// [Dismiss]: none of the sessions rondun asks about is where the work went on.
    pub(crate) fn dismiss_links(&mut self, out: &mut Vec<Out>, session: &SessionId) {
        let Some(links) = self.session_links() else {
            return;
        };
        let all: Vec<LinkDecision> = Self::suggestions_for(links, session)
            .map(|s| LinkDecision {
                from: s.from.clone(),
                to: s.to.session.clone(),
                stopped_at: s.stopped_at,
                back_at: None,
                decision: LinkState::Dismissed.into(),
                plan: None,
            })
            .collect();
        for d in all {
            self.decide_link(out, session.clone(), d);
        }
    }

    /// Sends what the person said about a pair of sessions. The same pair waits for its answer.
    pub(crate) fn decide_link(
        &mut self,
        out: &mut Vec<Out>,
        on: SessionId,
        decision: LinkDecision,
    ) {
        let waits = self
            .link_sent
            .values()
            .any(|s| s.decision.from == decision.from && s.decision.to == decision.to);
        if !self.connection.may_write() || waits {
            return;
        }
        self.link_failed = None;
        if let Some(p) = &mut self.link_picker {
            p.failed = None;
        }
        let g = self.ask_route(
            out,
            Target::LinkDecide,
            "local_link_decide",
            Some(serde_json::to_value(&decision).expect("JSON")),
        );
        self.link_sent.insert(g, LinkSent { on, decision });
    }

    /// The core's answer to a decision: every link and suggestion, as they are now.
    pub(crate) fn link_answered(
        &mut self,
        out: &mut Vec<Out>,
        id: u64,
        result: Result<One<SessionLinks>, Failure>,
        now: Millis,
    ) {
        let Some(LinkSent { on, decision }) = self.link_sent.remove(&id) else {
            return;
        };
        match result {
            Ok(one) => {
                if let Some(summary) = self.sessions_summary.data_mut() {
                    summary.links = Some(one.view);
                }
                if decision.decision.0 == LinkState::Linked {
                    self.linked(out, on, &decision, now);
                }
            }
            Err(failure) => match self.link_picker.as_mut().filter(|p| p.session == on) {
                Some(p) => {
                    p.failed = Some(failure.message);
                    if self.connection.may_write() {
                        self.read_link_choices(out, now);
                    }
                }
                None => self.link_failed = Some((on, failure.message)),
            },
        }
        // With the core gone nothing can be read; the next connection reads all of it.
        if !self.connection.may_write() {
            return;
        }
        // A link changes what asks for the person, which session a plan is at, and the stops.
        // The newer read of the links wins over one already on its way.
        self.read_sessions_summary(out, now);
        self.read_plans(out, now);
        self.read_stops(out, now);
        self.read_open_work(out, now);
    }

    /// The person linked two sessions: the picker closes, the line with [Undo] shows, and the
    /// selection follows the work.
    fn linked(&mut self, out: &mut Vec<Out>, on: SessionId, d: &LinkDecision, now: Millis) {
        let mut newest = None;
        if self.link_picker.as_ref().is_some_and(|p| p.session == on) {
            let picker = self.link_picker.take();
            newest = picker.and_then(|p| p.choices.data().map(|c| c.session.clone()));
        }
        // Nothing to hand over any more: a choice of a provider not yet made is over, and so is
        // the wait for one that never started.
        if let Screen::Work(w) = &self.screen
            && w.session == d.from
            && matches!(
                w.cont,
                Continue::Closed
                    | Continue::Picking { .. }
                    | Continue::Cancelled { .. }
                    | Continue::Failed { .. }
                    | Continue::Launched { .. }
            )
        {
            self.move_continue(ContinueMove::Close);
        }
        self.step_undo(
            out,
            UndoEvent::Did(
                Done::Linked {
                    on: on.clone(),
                    from: d.from.clone(),
                    to: d.to.clone(),
                    stopped_at: d.stopped_at.into(),
                },
                words::LINKED.into(),
            ),
            now,
        );
        let follows = self.screen == Screen::Section(Section::Now)
            && self.selected.as_ref().is_some_and(|w| w.session == d.from);
        if follows {
            let rows = self.filtered_rows();
            let shown = self
                .visible_entries(self.session_entries(&rows))
                .iter()
                .any(|e| e.row.as_ref().is_some_and(|r| r.session == d.to));
            if shown {
                self.select_session(out, d.to.clone());
            }
        }
        // Linked from the screen of an old session of a conversation that was opened again: the
        // link shows on the newest one.
        if let Some(session) = newest.filter(|s| s != &on)
            && matches!(&self.screen, Screen::Work(w) if w.session == on)
        {
            out.extend(self.update_one(Msg::OpenWork { session }));
        }
    }

    /// The picker, while it is open.
    pub fn link_picker_props(&self, now: Millis) -> Option<LinkPickerProps> {
        let p = self.link_picker.as_ref()?;
        let row = self.rows().into_iter().find(|r| r.session == p.session);
        let busy = self.link_busy(&p.session);
        let mut lists = Vec::new();
        let data = p.choices.data();
        if let Some(c) = data {
            for (went_on, heading, choices) in [
                (true, words::WENT_ON_IN, &c.went_on),
                (false, words::CAME_FROM, &c.came_from),
            ] {
                if !choices.is_empty() {
                    lists.push(LinkListProps {
                        heading: heading.into(),
                        rows: choices
                            .iter()
                            .map(|c| self.link_row(p, went_on, c, now))
                            .collect(),
                    });
                }
            }
        }
        // The person's own workspace has nobody else in it.
        let team = row
            .as_ref()
            .and_then(|r| self.repo_team(&r.repository))
            .is_some_and(|t| self.team_view(&t).is_none_or(|t| !t.is_personal));
        let mut what = vec![words::WHAT_A_LINK_DOES.to_owned()];
        if team {
            what.push(words::ONLY_HERE.into());
        }
        Some(LinkPickerProps {
            title: words::LINK_EXISTING.into(),
            session: row.map(|r| r.title).unwrap_or_default(),
            loading: data.is_none() && p.choices.is_waiting(),
            empty: (data.is_some() && lists.is_empty()).then(|| words::NOTHING_TO_LINK.into()),
            lists,
            what,
            button: words::LINK_SESSIONS.into(),
            can_send: p.picked.is_some() && !busy && self.connection.may_write(),
            busy,
            failed: p
                .failed
                .clone()
                .or_else(|| p.choices.failure().map(|f| f.message.clone())),
        })
    }

    fn link_row(&self, p: &LinkPicker, went_on: bool, c: &LinkChoice, now: Millis) -> LinkRowProps {
        let agent = agent_name(&c.other.agent);
        let title = title_of(&c.other);
        let word = c
            .word
            .known()
            .map_or_else(|| c.word.as_str().to_owned(), |w| w.label().to_owned());
        let mut meta = format!(
            "{agent} · {word} · last work {}",
            when(c.worked_at.into(), now, self.offset)
        );
        if let Some(folder) = &c.folder {
            meta.push_str(" · ");
            meta.push_str(folder);
        }
        let reason = c
            .reason
            .as_ref()
            .and_then(|r| r.known())
            .map(|r: LinkReason| r.label().to_owned());
        LinkRowProps {
            session: c.other.session.0.clone(),
            agent_word: c.other.agent.as_str().to_owned(),
            spoken: match &reason {
                Some(why) => format!("{title}, {meta}, {why}"),
                None => format!("{title}, {meta}"),
            },
            title,
            meta,
            reason,
            picked: p.picked.as_ref() == Some(&(went_on, c.other.session.clone())),
            action: Action::PickLink {
                went_on,
                other: c.other.session.0.clone(),
            },
        }
    }
}

impl LinkPicker {
    /// The choice the person made, as the core listed it.
    fn picked_choice(&self) -> Option<(bool, &LinkChoice)> {
        let (went_on, session) = self.picked.as_ref()?;
        let c = self.choices.data()?;
        let list = if *went_on { &c.went_on } else { &c.came_from };
        list.iter()
            .find(|c| &c.other.session == session)
            .map(|c| (*went_on, c))
    }
}
