//! Answering the cards of the Sessions screen: putting a card aside and bringing it back, the
//! number keys, the selection that moves with up and down, and the one undo
//! ([`crate::undo`]). Which cards may be put aside, their words and whether one is still aside
//! come from `rules::attention`.

use api::local::{CardAside, LinkDecision, LocalCardAside, LocalCardBack};
use api::{ProjectFileId, ProjectId, SessionId, TeamId, Word};
use rules::Millis;
use rules::attention::{AsideSubject, Card, put_aside_line, sharing_line, still_aside};
use rules::project_file::{COPY_NO_ANSWER, COPY_SIGNED_OUT, CopyAnswer};
use rules::session_link::LinkState;

use crate::app::{AppModel, Msg, Out, Screen, Section, Target};
use crate::props::Action;
use crate::sessions::{AnswerProps, CardProps, Entry, LineButtonProps, SessionsKey, UndoLineProps};
use crate::undo::{Done, Held, Undo, UndoEffect, UndoEvent, undo_step};

/// An aside or a bring-back sent and not answered yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AsideSent {
    Put(CardAside),
    Back(Card, String),
}

fn same(a: &CardAside, card: Card, subject: &str) -> bool {
    a.card.known() == Some(card) && a.subject == subject
}

/// One place a selection can sit on, in the order drawn.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Slot {
    Session(String),
    File(String),
}

impl AppModel {
    /// The cards put aside: the core's last list, with what was sent since.
    pub fn asides_now(&self) -> Vec<CardAside> {
        let mut v = self.asides.1.clone();
        for sent in self.aside_sent.values() {
            match sent {
                AsideSent::Put(a) => {
                    if let Some(card) = a.card.known() {
                        v.retain(|x| !same(x, card, &a.subject));
                    }
                    v.push(a.clone());
                }
                AsideSent::Back(card, subject) => v.retain(|x| !same(x, *card, subject)),
            }
        }
        v
    }

    /// A list of the cards put aside, from the summary or an aside's answer: kept when it is
    /// newer than the one kept, so an older read doesn't undo a newer aside.
    pub(crate) fn listed_asides(&mut self, generation: u64, list: &[CardAside]) {
        if generation > self.asides.0 {
            self.asides = (generation, list.to_vec());
        }
    }

    /// The card, subject and mark an entry would be put aside with; `None` when its card can't
    /// be put aside.
    pub fn aside_of(&self, e: &Entry) -> Option<(Card, String, String)> {
        let card = e.card.filter(|c| c.may_put_aside(self.wait_until(e)))?;
        let (subject, mark) = match (card, &e.row, &e.need) {
            (Card::PlanToApprove, Some(r), _) => {
                let p = e.plan.as_ref()?;
                let mark = AsideSubject::File {
                    file: p.file.as_str(),
                    version: p.changed_at.0,
                }
                .mark();
                (r.session.0.clone(), mark)
            }
            (_, Some(r), _) => {
                let mark = AsideSubject::Session {
                    word: r.session_view.word.known()?,
                    last_event_at: r.last_event_at,
                }
                .mark();
                (r.session.0.clone(), mark)
            }
            (_, None, Some(n)) => {
                let mark = AsideSubject::Project {
                    team: n.share.as_ref().map(|t| t.id.as_str()),
                }
                .mark();
                (n.project.as_str().to_owned(), mark)
            }
            (_, None, None) => {
                let r = e.repo.as_ref()?;
                let mark = AsideSubject::Repository {
                    team: r.copy.team.as_str(),
                }
                .mark();
                (r.repository.as_str().to_owned(), mark)
            }
        };
        Some((card, subject, mark))
    }

    /// The entry's card is put aside, and its subject has not changed since
    /// (`rules::attention::still_aside`).
    pub fn is_aside(&self, e: &Entry) -> bool {
        let Some((card, subject, mark)) = self.aside_of(e) else {
            return false;
        };
        self.asides_now().iter().any(|a| {
            same(a, card, &subject)
                && still_aside(&a.mark, a.until.map(|t| Millis(t.0)), &mark, self.now)
        })
    }

    /// The entry's answer is held for an undo, or on its way: the card is out of the list.
    pub fn is_held(&self, e: &Entry) -> bool {
        match (e.card, &e.need) {
            (Some(Card::ShareOffer), Some(n)) => self.share_held(&n.project),
            (Some(Card::TwoVersions), Some(n)) => n.copy.as_ref().is_some_and(|c| {
                matches!(self.undo.held(), Some(Held::Resolve { copy, .. }) if copy == &c.id)
                    || self.files.resolve_busy(&n.project, &c.id)
            }),
            (Some(Card::TeamHasIt), _) => e
                .repo
                .as_ref()
                .is_some_and(|r| self.team_copy_held(&r.repository)),
            _ => false,
        }
    }

    /// Puts a card aside at once; the undo can bring it back.
    pub(crate) fn put_aside(
        &mut self,
        out: &mut Vec<Out>,
        (card, subject, mark): (Card, String, String),
        title: String,
        until: Option<Millis>,
        now: Millis,
    ) {
        if !self.connection.may_write() || !card.may_put_aside(until) {
            return;
        }
        self.step_undo(
            out,
            UndoEvent::Did(
                Done::Aside {
                    card,
                    subject: subject.clone(),
                },
                put_aside_line(&title),
            ),
            now,
        );
        let body = LocalCardAside {
            card: Word(card),
            subject: subject.clone(),
            mark: mark.clone(),
            until: until.map(Into::into),
        };
        let g = self.ask_route(
            out,
            Target::CardAside,
            "local_card_aside",
            Some(serde_json::to_value(body).expect("JSON")),
        );
        self.aside_sent.insert(
            g,
            AsideSent::Put(CardAside {
                card: card.into(),
                subject,
                mark,
                until: until.map(Into::into),
                at: now.into(),
            }),
        );
    }

    /// Brings a card put aside back into the list.
    pub(crate) fn bring_back(&mut self, out: &mut Vec<Out>, card: Card, subject: String) {
        if !self.connection.may_write() {
            return;
        }
        let body = LocalCardBack {
            card: Word(card),
            subject: subject.clone(),
        };
        let g = self.ask_route(
            out,
            Target::CardAside,
            "local_card_back",
            Some(serde_json::to_value(body).expect("JSON")),
        );
        self.aside_sent.insert(g, AsideSent::Back(card, subject));
    }

    /// [Share with <team>], from a card of Sessions or from Projects: the offer leaves at once
    /// and the share waits for the time to undo it. The one way a button shares a project.
    pub(crate) fn hold_share(
        &mut self,
        out: &mut Vec<Out>,
        project: ProjectId,
        team: TeamId,
        now: Millis,
    ) {
        let Some(name) = self.files.project(&project).map(|v| v.project.name.clone()) else {
            return;
        };
        self.hold_share_named(out, project, &name, team, now);
    }

    /// [`Self::hold_share`] for a project named `name`, which the list may not show yet (one
    /// just made).
    pub(crate) fn hold_share_named(
        &mut self,
        out: &mut Vec<Out>,
        project: ProjectId,
        name: &str,
        team: TeamId,
        now: Millis,
    ) {
        if !self.connection.may_write() {
            return;
        }
        let offered = self
            .files
            .project(&project)
            .and_then(|v| v.share_to.as_ref())
            .filter(|t| t.id == team)
            .map(|t| t.name.clone());
        let team_name = offered
            .or_else(|| {
                let me = self.account.signed_in()?;
                me.teams
                    .iter()
                    .find(|t| t.id == team)
                    .map(|t| t.name.clone())
            })
            .unwrap_or_else(|| team.as_str().to_owned());
        let line = sharing_line(name, &team_name);
        self.step_undo(
            out,
            UndoEvent::Hold(Held::Share { project, team }, line),
            now,
        );
    }

    /// The share of `project` is held for the undo, or on its way: its offer is out of view.
    pub fn share_held(&self, project: &ProjectId) -> bool {
        matches!(self.undo.held(), Some(Held::Share { project: p, .. }) if p == project)
            || self.files.share_busy(project)
    }

    /// The line at the bottom of a screen after an answer that can be undone.
    pub fn undo_line_props(&self, now: Millis) -> Option<UndoLineProps> {
        let text = self.undo.line(now)?.to_owned();
        let told = self.undo.told();
        let button = match told {
            None => Some(LineButtonProps {
                label: rules::ClosedList::label(rules::attention::AsideWord::Undo).into(),
                action: Action::Undo,
            }),
            Some(t) if !t.saved && self.project_has_plan(&t.plan.project, Some(&t.plan.file)) => {
                Some(LineButtonProps {
                    label: rules::plan_order::OPEN_PLAN.to_owned(),
                    action: Action::OpenPlanFile(t.plan.project.0.clone(), t.plan.file.0.clone()),
                })
            }
            Some(_) => None,
        };
        let failed = told.is_some_and(|t| !t.saved);
        Some(UndoLineProps {
            text,
            button,
            alert: failed,
            close: failed.then(|| LineButtonProps {
                label: "Close".to_owned(),
                action: Action::CloseUndoLine,
            }),
        })
    }

    /// [Keep mine], [Keep theirs] or [Keep both] from the card of two versions: the card leaves
    /// at once and the answer waits for the time to undo it. Only an answer the card offers
    /// now is held.
    pub(crate) fn hold_resolve(
        &mut self,
        out: &mut Vec<Out>,
        project: ProjectId,
        copy: ProjectFileId,
        answer: CopyAnswer,
        now: Millis,
    ) {
        let Some((path, made_here)) = self.files.needs().into_iter().find_map(|n| {
            let c = n.copy.filter(|c| c.id == copy && n.project == project)?;
            Some((n.path?, c.made_here))
        }) else {
            return;
        };
        if !self.connection.may_write()
            || self.copy_blocked(&project).is_some()
            || !self
                .copy_answers_of(&project, &copy)
                .iter()
                .any(|a| a.answer.known() == Some(answer) && a.allowed)
        {
            return;
        }
        let line = answer.held_line(made_here, &path);
        self.step_undo(
            out,
            UndoEvent::Hold(
                Held::Resolve {
                    project,
                    copy,
                    path,
                    answer,
                },
                line,
            ),
            now,
        );
    }

    /// The answers the core offers now for `copy`.
    fn copy_answers_of(
        &self,
        project: &ProjectId,
        copy: &ProjectFileId,
    ) -> Vec<api::project::CopyAnswerView> {
        self.files
            .files(project)
            .iter()
            .find(|f| &f.id == copy)
            .and_then(|f| f.copy.as_ref())
            .map(|c| c.answers.clone())
            .unwrap_or_default()
    }

    /// Why no answer to two versions can be given in `project` now, as far as the sign-in
    /// says: it has no such team, or the team server doesn't answer. Both versions stay.
    pub(crate) fn copy_blocked(&self, project: &ProjectId) -> Option<&'static str> {
        let team = self.files.project(project).and_then(|v| v.team.as_ref());
        match team {
            Some(t) if self.account.lacks_team(t) => Some(COPY_SIGNED_OUT),
            Some(_) if self.account.no_answer() => Some(COPY_NO_ANSWER),
            _ => None,
        }
    }

    /// Moves the undo and does what the step asks.
    pub(crate) fn step_undo(&mut self, out: &mut Vec<Out>, event: UndoEvent, now: Millis) {
        // What the core did can't be taken back while it is away: the line stays, for as long as
        // it would.
        if matches!((&event, &self.undo), (UndoEvent::Undo, Undo::Done { .. }))
            && !self.connection.may_write()
        {
            return;
        }
        let (next, effects) = undo_step(&self.undo, event, now);
        self.undo = next;
        for effect in effects {
            match effect {
                UndoEffect::Send(Held::Share { project, team }) => {
                    self.share_project(out, project, team)
                }
                UndoEffect::Send(Held::Resolve {
                    project,
                    copy,
                    path,
                    answer,
                }) => self.resolve_copy(out, project, copy, path, answer),
                UndoEffect::Send(Held::TeamCopy {
                    repository,
                    answer,
                    team,
                }) => self.send_team_copy(out, repository, answer, team),
                UndoEffect::Send(Held::Move {
                    team,
                    repositories,
                    history,
                }) => self.send_move(out, team, repositories, history),
                UndoEffect::TakeBack(Done::Aside { card, subject }) => {
                    self.bring_back(out, card, subject)
                }
                UndoEffect::TakeBack(Done::Linked { on, link }) => self.decide_link(
                    out,
                    on,
                    LinkDecision {
                        decision: LinkState::Dismissed.into(),
                        plan: None,
                        ..link
                    },
                ),
                UndoEffect::TakeBack(Done::PlanOrder(change)) => {
                    self.take_plan_back(out, *change, now)
                }
            }
        }
    }

    /// A card chosen on Sessions: a session's card selects the session; a project file's card
    /// is selected itself, and no session shows beside the list.
    pub(crate) fn select_card(&mut self, out: &mut Vec<Out>, id: String) {
        let rows = self.filtered_rows();
        let is_session = self
            .session_entries(&rows)
            .iter()
            .any(|e| e.row.as_ref().is_some_and(|r| r.session.0 == id));
        if is_session {
            self.select_session(out, SessionId::new(id));
        } else {
            self.selected = None;
            self.selected_file = Some(id);
        }
    }

    /// A dialog or a menu is open over the screen: keys are its own.
    fn dialog_open(&self) -> bool {
        self.add_repo.open
            || self.create_team.open
            || self.new_file.open
            || self.new_plan.open
            || self.new_project.open
            || self.confirm_delete_project.is_some()
            || self.team_menu_open
            || self.move_list.open
            || self.link_picker.is_some()
            || self.plan_gesture.is_some()
    }

    /// The selected card as drawn, with its buttons.
    fn selected_card(&self, now: Millis) -> Option<CardProps> {
        self.now_props(now)
            .groups
            .into_iter()
            .flat_map(|g| g.cards)
            .find(|c| c.selected)
    }

    /// Every card and row, in the order drawn.
    fn slots(&self, now: Millis) -> Vec<Slot> {
        self.now_props(now)
            .groups
            .into_iter()
            .flat_map(|g| {
                g.cards
                    .into_iter()
                    .map(|c| match c.session {
                        Some(s) => Slot::Session(s),
                        None => Slot::File(c.id),
                    })
                    .chain(g.lines.into_iter().map(|l| Slot::Session(l.session)))
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// A key on Sessions: only there, only when no text field has the focus and no dialog is
    /// open.
    pub(crate) fn sessions_key(
        &mut self,
        out: &mut Vec<Out>,
        key: SessionsKey,
        typing: bool,
        now: Millis,
    ) {
        // The one list shows its own undo line: Cmd+Z works there.
        if !typing && key == SessionsKey::Undo && self.move_list.open {
            self.step_undo(out, UndoEvent::Undo, now);
            return;
        }
        if typing || self.dialog_open() {
            return;
        }
        // The undo line shows on Sessions, on Projects and on Plans: Cmd+Z works on each.
        if key == SessionsKey::Undo
            && matches!(
                self.screen,
                Screen::Section(Section::Now | Section::Files | Section::Plans)
            )
        {
            self.step_undo(out, UndoEvent::Undo, now);
            return;
        }
        if self.screen != Screen::Section(Section::Now) {
            return;
        }
        let msg = match key {
            SessionsKey::Undo => {
                self.step_undo(out, UndoEvent::Undo, now);
                return;
            }
            SessionsKey::Up | SessionsKey::Down => {
                let slots = self.slots(now);
                let at = match (&self.selected_file, &self.selected) {
                    (Some(f), _) => slots.iter().position(|s| s == &Slot::File(f.clone())),
                    (None, Some(w)) => slots
                        .iter()
                        .position(|s| s == &Slot::Session(w.session.0.clone())),
                    (None, None) => None,
                };
                let to = match (at, key) {
                    (None, _) => 0,
                    (Some(i), SessionsKey::Down) => (i + 1).min(slots.len().saturating_sub(1)),
                    (Some(i), _) => i.saturating_sub(1),
                };
                match slots.get(to) {
                    Some(Slot::Session(s)) => Msg::SelectSession(SessionId::new(s.clone())),
                    Some(Slot::File(id)) => Msg::SelectCard(id.clone()),
                    None => return,
                }
            }
            SessionsKey::Enter => match (&self.selected_file, &self.selected) {
                (Some(_), _) => {
                    let Some(card) = self.selected_card(now) else {
                        return;
                    };
                    let Some(open) = card
                        .answers
                        .into_iter()
                        .find(|a| matches!(a.action, Action::OpenProject(_)))
                    else {
                        return;
                    };
                    match open.action.msg(now, String::new) {
                        Some(m) => m,
                        None => return,
                    }
                }
                (None, Some(w)) => Msg::OpenWork {
                    session: w.session.clone(),
                },
                (None, None) => return,
            },
            SessionsKey::Number(n) => {
                let p = self.now_props(now);
                let Some(card) = p
                    .groups
                    .into_iter()
                    .flat_map(|g| g.cards)
                    .find(|c| c.selected)
                else {
                    return;
                };
                let buttons: Vec<AnswerProps> = crate::sessions::pane_buttons(card, p.selected);
                let Some(a) = usize::from(n)
                    .checked_sub(1)
                    .and_then(|i| buttons.into_iter().nth(i))
                    .filter(|a| a.enabled)
                else {
                    return;
                };
                // No card's answer makes a takeover id: none is needed.
                match a.action.msg(now, String::new) {
                    Some(m) => m,
                    None => return,
                }
            }
        };
        out.extend(self.update_one(msg));
    }
}
