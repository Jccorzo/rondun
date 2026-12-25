//! Links between sessions, on the desktop: the question on a session whose work may have gone on
//! in another one, the picker that links two sessions by hand, and the lines that say where work
//! went on and where it came from. The states, the reasons and the words are
//! `rules::session_link`'s; what may be linked is decided by the core.

use api::local::{
    LinkChoice, LinkChoices, LinkDecision, LinkEnd, LinkPlan, LinkSuggestion, LocalPlanView,
    SessionLink, SessionLinks,
};
use api::requests::One;
use api::{ProjectFileId, SessionId, TeamId, Time};
use hot_ui::HotValue;
use rules::session::Agent;
use rules::session_link::{self as words, LinkReason, LinkState};
pub use rules::settings::{LINK_QUESTIONS_LABEL, LINK_QUESTIONS_NOTE};
use rules::{ClosedList, Millis};

use crate::app::{AppModel, Msg, Out, Screen, Section, Target};
use crate::clock::when;
use crate::load::{Failure, Load};
use crate::now::{Row, agent_name, went_on_in};
use crate::props::{Action, matches_list};
use crate::sessions::AnswerProps;
use crate::undo::{Done, UndoEvent};
use crate::work::{Continue, ContinueMove};

/// At most this many past links are named on one session, each way.
const PAST_SHOWN: usize = 3;

/// The one picker that links two sessions, open for `session`.
#[derive(Clone, Debug, PartialEq)]
pub struct LinkPicker {
    pub session: SessionId,
    pub choices: Load<LinkChoices>,
    /// What the person searches the lists for.
    pub search: String,
    /// Nothing is chosen for the person. A choice the lists don't show is no longer chosen.
    pub picked: Option<LinkPick>,
    /// The plan the person chose to go with the link. It counts while the choice offers it;
    /// otherwise the first plan goes.
    pub plan: Option<ProjectFileId>,
    /// Why the last link asked for here wasn't made.
    pub failed: Option<String>,
}

/// One choice of the picker. A session is in the lists once for each stop it may be linked at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkPick {
    /// The work went on in `other`; `false`: it came from there.
    pub went_on: bool,
    pub other: SessionId,
    pub stopped_at: Time,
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
    /// "shop-web · Mac mini": see [`place_of`].
    pub place: String,
    /// The work went on there once and isn't there any more: the line is history.
    pub past: bool,
    /// [Open that session]; `None` when no board the app has lists it.
    pub open: Option<AnswerProps>,
    /// [Remove link]; `None` for a link the reader may not take back.
    pub remove: Option<AnswerProps>,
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
    /// [Link existing session]; `None` while the question has its own button for it, and for a
    /// session of a teammate or another machine.
    pub offer: Option<AnswerProps>,
    /// Why the last answer given here didn't happen.
    pub failed: Option<String>,
}

/// One choice in the picker.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct LinkRowProps {
    pub id: String,
    pub session: String,
    pub agent_word: String,
    pub title: String,
    /// "Codex · Working · last work 14:02 · shop-web · Mac mini · /Users/ana/shop"; for an
    /// earlier stop its times: "stopped 10:02, back 11:30".
    pub meta: String,
    /// "Worked on the same plan": why rondun would ask about it.
    pub reason: Option<String>,
    pub picked: bool,
    pub action: Action,
    pub spoken: String,
}

/// One of the picker's lists.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct LinkListProps {
    /// "Continued in", "Continued in, before you came back" or "Continued from".
    pub heading: String,
    pub rows: Vec<LinkRowProps>,
}

/// The choice of the plan that goes with a link, when the source worked on two or more.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct LinkPlanProps {
    /// "Plan".
    pub label: String,
    /// The chosen plan's title and path.
    pub title: String,
    pub path: String,
    /// Every plan, by title and path, with what choosing it does.
    pub choices: Vec<(String, Action)>,
}

/// The picker.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct LinkPickerProps {
    /// "Link existing session".
    pub title: String,
    /// The title of the session it is open for.
    pub session: String,
    pub search: String,
    pub loading: bool,
    pub lists: Vec<LinkListProps>,
    /// Said instead of the lists when the core offers no session.
    pub empty: Option<String>,
    /// The search leaves none of the sessions.
    pub no_match: bool,
    /// What a link does.
    pub what: String,
    pub plan: Option<LinkPlanProps>,
    /// Who sees the link, when a team with others in it may ask.
    pub team: Option<String>,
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

/// The names that say where a link's other end is, those the core sent: its repository, its
/// person and its machine. Empty for the person's own session in this repository, here.
fn place_of(end: &LinkEnd) -> String {
    let names = [
        end.repository.as_ref().map(|r| r.name.as_str()),
        end.person.as_ref().map(|p| p.name.as_str()),
        end.machine.as_ref().map(|m| m.name.as_str()),
    ];
    names.into_iter().flatten().collect::<Vec<_>>().join(" · ")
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
        back_at: d.back_at.map(|t| t.0),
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
        detail: match place_of(&s.to) {
            place if place.is_empty() => format!("{} · {at}", title_of(&s.to)),
            place => format!("{} · {place} · {at}", title_of(&s.to)),
        },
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

    /// The links, for a session the person may link: their own, on this machine.
    fn links_from(&self, r: &Row) -> Option<&SessionLinks> {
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
        Self::suggestions_for(self.links_from(r)?, &r.session)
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
        let links = self.session_links()?;
        let on = &r.session;
        let this = r.session_view.agent.known();
        let enabled = self.connection.may_write() && !self.link_busy(on);
        let at = |t: Time| when(t.into(), now, self.offset);
        // The work may have gone there and come back, more than once: several lines name one
        // session, and each has buttons of its own.
        let line = |way: &str, text: String, end: &LinkEnd, l: &SessionLink| {
            let id = |what: &str| format!("link-{way}{what}-{}-{}", end.session.0, l.stopped_at.0);
            let may_remove = l
                .actions
                .iter()
                .any(|a| a.allowed && a.action.known() == Some(rules::actions::Action::RemoveLink));
            LinkLineProps {
                id: id(""),
                agent_word: end.agent.as_str().to_owned(),
                text,
                detail: format!("{} · {}", title_of(end), at(l.stopped_at)),
                place: place_of(end),
                past: false,
                open: self.repo_of(&end.session).map(|_| {
                    button(
                        id("-open"),
                        words::OPEN_IT,
                        false,
                        Action::OpenWork(end.session.0.clone()),
                        true,
                    )
                }),
                remove: may_remove.then(|| {
                    button(
                        id("-remove"),
                        rules::actions::Action::RemoveLink.label(),
                        false,
                        decide(
                            on,
                            LinkDecision {
                                from: l.from.session.clone(),
                                to: l.to.session.clone(),
                                stopped_at: l.stopped_at,
                                back_at: l.back_at,
                                decision: LinkState::Dismissed.into(),
                                plan: None,
                            },
                        ),
                        enabled,
                    )
                }),
            }
        };
        let mut lines: Vec<LinkLineProps> = Vec::new();
        if let Some(l) = &r.continued {
            lines.push(line("to", went_on_in(l), &l.to, l));
        }
        // Then the links of the past, which say where the work once went.
        let went = links.links.iter().filter(|l| &l.from.session == on);
        for l in went.filter(|l| !l.current).take(PAST_SHOWN) {
            let mut past = line("to", went_on_in(l), &l.to, l);
            past.past = true;
            if let Some(back) = l.back_at {
                past.detail.push_str(&format!(", back {}", at(back)));
            }
            lines.push(past);
        }
        // The newest link from each session the work came from, those of the past too.
        let mut from: Vec<&SessionLink> = Vec::new();
        for l in links.links.iter().filter(|l| &l.to.session == on) {
            if from.len() < PAST_SHOWN && from.iter().all(|x| x.from.session != l.from.session) {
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
        let failed = self
            .link_failed
            .as_ref()
            .filter(|(s, _)| s == on)
            .map(|(_, why)| why.clone());
        // A session of a teammate or another machine only says where its work went.
        if self.links_from(r).is_none() {
            return (!lines.is_empty() || failed.is_some()).then_some(LinkProps {
                lines,
                ask: None,
                offer: None,
                failed,
            });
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
            failed,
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
            search: String::new(),
            picked: None,
            plan: None,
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
        self.drop_hidden_pick();
    }

    /// The picker's lists as the search leaves them, in order: the heading, whether the work
    /// went on there, and the choices.
    fn link_lists<'a>(&self, p: &'a LinkPicker) -> Vec<(&'static str, bool, Vec<&'a LinkChoice>)> {
        let Some(c) = p.choices.data() else {
            return Vec::new();
        };
        // A choice names its repository and its machine only when they are others.
        let here = self.rows().into_iter().find(|r| r.session == p.session);
        let (repository, machine) = here.map_or_else(Default::default, |r| {
            (r.repo_name, r.session_view.machine.name)
        });
        let query = p.search.to_lowercase();
        let shown = |c: &&LinkChoice| {
            let o = &c.other;
            let fields = [
                Some(&agent_name(&o.agent)),
                o.title.as_ref(),
                c.folder.as_ref(),
                Some(o.repository.as_ref().map_or(&repository, |r| &r.name)),
                Some(o.machine.as_ref().map_or(&machine, |m| &m.name)),
            ];
            matches_list(&query, fields.into_iter().flatten())
        };
        let went_on = |earlier: bool| {
            let all = c.went_on.iter();
            all.filter(move |c| c.back_at.is_some() == earlier)
        };
        [
            (
                words::WENT_ON_IN,
                true,
                went_on(false).filter(shown).collect(),
            ),
            (
                words::WENT_ON_BEFORE,
                true,
                went_on(true).filter(shown).collect(),
            ),
            (
                words::CAME_FROM,
                false,
                c.came_from.iter().filter(shown).collect(),
            ),
        ]
        .into_iter()
        .filter(|(_, _, choices): &(_, _, Vec<_>)| !choices.is_empty())
        .collect()
    }

    /// Every choice the lists show, in order.
    fn shown_picks(&self, p: &LinkPicker) -> Vec<LinkPick> {
        self.link_lists(p)
            .into_iter()
            .flat_map(|(_, went_on, choices)| {
                choices.into_iter().map(move |c| LinkPick::of(went_on, c))
            })
            .collect()
    }

    /// A choice that isn't offered any more, or that the search hides, is no longer chosen:
    /// nothing is linked that the person doesn't see.
    fn drop_hidden_pick(&mut self) {
        let hidden = self.link_picker.as_ref().is_some_and(|p| {
            let picked = p.picked.as_ref();
            picked.is_some_and(|picked| !self.shown_picks(p).contains(picked))
        });
        if let Some(p) = self.link_picker.as_mut().filter(|_| hidden) {
            p.picked = None;
        }
    }

    pub(crate) fn search_links(&mut self, text: String) {
        if let Some(p) = &mut self.link_picker {
            p.search = text;
            self.drop_hidden_pick();
        }
    }

    pub(crate) fn pick_link(&mut self, pick: LinkPick) {
        if let Some(p) = &mut self.link_picker {
            // The plan is one of the link's source.
            let same_source = p.picked.as_ref().is_some_and(|old| {
                old.went_on == pick.went_on && (pick.went_on || old.other == pick.other)
            });
            if !same_source {
                p.plan = None;
            }
            p.picked = Some(pick);
        }
    }

    /// The arrow keys: the choice above or below the chosen one, across the lists.
    pub(crate) fn step_link(&mut self, down: bool) {
        let Some(p) = &self.link_picker else {
            return;
        };
        let mut all = self.shown_picks(p);
        let at = all.iter().position(|x| p.picked.as_ref() == Some(x));
        let next = match (at, down) {
            (Some(i), true) => i + 1,
            (Some(i), false) => i.wrapping_sub(1),
            (None, true) => 0,
            (None, false) => all.len().wrapping_sub(1),
        };
        if next < all.len() {
            self.pick_link(all.swap_remove(next));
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
        // Also when it is the first one: the core reads the plans again, and another one may be
        // the first by then.
        let plan = p.chosen_plan().map(|x| x.file.clone());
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
            back_at: c.back_at,
            decision: LinkState::Linked.into(),
            plan,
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

    /// Sends what the person said about a pair of sessions. The same stop of the same pair waits
    /// for its answer.
    pub(crate) fn decide_link(
        &mut self,
        out: &mut Vec<Out>,
        on: SessionId,
        decision: LinkDecision,
    ) {
        let key = |d: &LinkDecision| (d.from.clone(), d.to.clone(), d.stopped_at);
        let waits = self
            .link_sent
            .values()
            .any(|s| key(&s.decision) == key(&decision));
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
    /// selection follows the work. For an earlier stop there is nothing to follow: the work came
    /// back, and the session goes on as before.
    fn linked(&mut self, out: &mut Vec<Out>, on: SessionId, d: &LinkDecision, now: Millis) {
        let mut newest = None;
        if self.link_picker.as_ref().is_some_and(|p| p.session == on) {
            let picker = self.link_picker.take();
            newest = picker.and_then(|p| p.choices.data().map(|c| c.session.clone()));
        }
        // Nothing to hand over any more: a choice of a provider not yet made is over, and so is
        // the wait for one that never started.
        if let Screen::Work(w) = &self.screen
            && d.back_at.is_none()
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
                    link: d.clone(),
                },
                words::LINKED.into(),
            ),
            now,
        );
        let follows = d.back_at.is_none()
            && self.screen == Screen::Section(Section::Now)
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

    /// A team with others in it. The person's own workspace has nobody else.
    pub(crate) fn has_others(&self, team: Option<TeamId>) -> bool {
        team.is_some_and(|t| self.team_view(&t).is_none_or(|t| !t.is_personal))
    }

    /// Who sees the link of the chosen pair; `None` where nobody else could.
    fn who_sees_it(&self, here: &Row, c: &LinkChoice) -> Option<&'static str> {
        let here = self.has_others(self.repo_team(&here.repository));
        let there = c.other.repository.as_ref().map_or(here, |r| {
            self.has_others(self.repo_team(&r.id).or_else(|| r.team.clone()))
        });
        match c.in_team {
            true => (here && there).then_some(words::TEAM_SEES_IT),
            false => here.then_some(words::ONLY_HERE),
        }
    }

    /// The picker, while it is open.
    pub fn link_picker_props(&self, now: Millis) -> Option<LinkPickerProps> {
        let p = self.link_picker.as_ref()?;
        let row = self.rows().into_iter().find(|r| r.session == p.session);
        let busy = self.link_busy(&p.session);
        let data = p.choices.data();
        let offered = data.map(|c| c.went_on.len() + c.came_from.len());
        let lists: Vec<LinkListProps> = self
            .link_lists(p)
            .into_iter()
            .map(|(heading, went_on, choices)| LinkListProps {
                heading: heading.into(),
                rows: choices
                    .into_iter()
                    .map(|c| self.link_row(p, went_on, c, now))
                    .collect(),
            })
            .collect();
        let team = row
            .as_ref()
            .zip(p.picked_choice())
            .and_then(|(r, (_, c))| self.who_sees_it(r, c));
        Some(LinkPickerProps {
            title: words::LINK_EXISTING.into(),
            session: row.map(|r| r.title).unwrap_or_default(),
            search: p.search.clone(),
            loading: data.is_none() && p.choices.is_waiting(),
            empty: (offered == Some(0)).then(|| words::NOTHING_TO_LINK.into()),
            no_match: lists.is_empty() && offered.is_some_and(|n| n > 0),
            lists,
            what: words::WHAT_A_LINK_DOES.into(),
            plan: p.chosen_plan().map(|chosen| LinkPlanProps {
                label: words::WHICH_PLAN.into(),
                title: chosen.title.clone(),
                path: chosen.path.clone(),
                choices: p
                    .plans()
                    .iter()
                    .map(|x| {
                        (
                            format!("{} · {}", x.title, x.path),
                            Action::PickLinkPlan(x.file.0.clone()),
                        )
                    })
                    .collect(),
            }),
            team: team.map(str::to_owned),
            button: words::LINK_SESSIONS.into(),
            can_send: p.picked_choice().is_some() && !busy && self.connection.may_write(),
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
        let at = |t: Time| when(t.into(), now, self.offset);
        let time = match c.back_at {
            // One session is listed for each stop: only its times tell them apart.
            Some(back) => format!("stopped {}, back {}", at(c.stopped_at), at(back)),
            None => format!("last work {}", at(c.worked_at)),
        };
        let mut meta = format!("{agent} · {word} · {time}");
        for more in [place_of(&c.other), c.folder.clone().unwrap_or_default()] {
            if !more.is_empty() {
                meta.push_str(" · ");
                meta.push_str(&more);
            }
        }
        let reason = c
            .reason
            .as_ref()
            .and_then(|r| r.known())
            .map(|r: LinkReason| r.label().to_owned());
        let pick = LinkPick::of(went_on, c);
        LinkRowProps {
            id: format!(
                "link-row-{}-{}-{}",
                if went_on { "to" } else { "from" },
                pick.other.0,
                pick.stopped_at.0
            ),
            session: c.other.session.0.clone(),
            agent_word: c.other.agent.as_str().to_owned(),
            spoken: match &reason {
                Some(why) => format!("{title}, {meta}, {why}"),
                None => format!("{title}, {meta}"),
            },
            title,
            meta,
            reason,
            picked: p.picked.as_ref() == Some(&pick),
            action: Action::PickLink {
                went_on,
                other: pick.other.0,
                stopped_at: pick.stopped_at.0,
            },
        }
    }
}

impl LinkPick {
    fn of(went_on: bool, c: &LinkChoice) -> LinkPick {
        LinkPick {
            went_on,
            other: c.other.session.clone(),
            stopped_at: c.stopped_at,
        }
    }
}

impl LinkPicker {
    /// The choice the person made, as the core listed it.
    fn picked_choice(&self) -> Option<(bool, &LinkChoice)> {
        let picked = self.picked.as_ref()?;
        let c = self.choices.data()?;
        let list = if picked.went_on {
            &c.went_on
        } else {
            &c.came_from
        };
        list.iter()
            .find(|c| &LinkPick::of(picked.went_on, c) == picked)
            .map(|c| (picked.went_on, c))
    }

    /// The plans that may go with the link: those of its source, for an earlier stop those it had
    /// by then. None when there is nothing to choose, or when the other session is on another
    /// machine: no plan of this one moves there.
    fn plans(&self) -> &[LinkPlan] {
        let plans = match (self.picked_choice(), self.choices.data()) {
            (Some((_, c)), _) if c.other.machine.is_some() => &[],
            (Some((true, c)), Some(data)) if c.back_at.is_none() => &data.plans[..],
            (Some((_, c)), _) => &c.plans[..],
            _ => &[],
        };
        if plans.len() < 2 { &[] } else { plans }
    }

    /// The plan that goes with the link, while there is a choice of plans.
    fn chosen_plan(&self) -> Option<&LinkPlan> {
        let plans = self.plans();
        plans
            .iter()
            .find(|x| self.plan.as_ref() == Some(&x.file))
            .or(plans.first())
    }
}
