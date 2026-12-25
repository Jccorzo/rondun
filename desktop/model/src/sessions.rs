//! The Sessions screen: its groups, the cards that ask for an answer, the compact rows, the
//! pill filters, the person filter, the selected session beside the list, and the list of
//! agents in the left panel. Which group a session sits in, which card it gets and which dot it
//! shows come from `rules::attention`; the answers are only what the core allows and the app can
//! really do.

use hot_ui::HotValue;
use rules::ClosedList;
use rules::Millis;
use rules::attention::{
    AsideWord, Card, Dot, ReviewSpot, aside_count, offers_review, review_label, reviewers, word_dot,
};
use rules::project_file::{CopyAnswer, PlanApproval, plan_approval, two_versions_text};
use rules::session::Agent;
use rules::stop::{limit_reset_line, wait_until_label};
use rules::words::SessionWord;

use crate::app::{AppModel, Screen, Section};
use crate::clock::{hh_mm, length};
use crate::files::{Need, NeedKind};
use crate::now::{Filter, Group, Row, Whose};
use crate::props::{Action, PlanStepProps};
use crate::saved::LoopWarningProps;
use crate::style::Tone;
use crate::work::WorkScreen;

/// At most this many providers get a button on one card.
const MAX_PROVIDERS: usize = 3;
/// A limit's reset is notified only when the app sees it come within this long.
const LIMIT_NOTICE_WITHIN: Millis = Millis::minutes(5);
/// At most this many changed files are listed beside the list.
const FILES_SHOWN: usize = 8;

/// The tone of a dot: the theme token its colour comes from.
pub fn dot_tone(dot: Option<Dot>) -> Tone {
    match dot {
        Some(Dot::Stopped) => Tone::Stop,
        Some(Dot::NeedsAnswer) => Tone::Warn,
        Some(Dot::YourTurn) => Tone::Wait,
        Some(Dot::Working) => Tone::Ok,
        Some(Dot::Quiet) | None => Tone::Off,
    }
}

/// One thing on the Sessions screen, before it becomes props: a session (as a card or a row),
/// or a project file that needs an answer.
#[derive(Clone, Debug)]
pub struct Entry {
    pub group: Group,
    /// `None`: a compact row.
    pub card: Option<Card>,
    pub row: Option<Row>,
    /// For a project file's card.
    pub need: Option<Need>,
    /// The session's plan, as the core lists it.
    pub plan: Option<api::local::LocalPlanView>,
    /// For a repository's card: the team that already has it.
    pub repo: Option<crate::moves::TeamCopyNeed>,
}

impl Entry {
    /// A session's entry: its group and its card, from its row and its plan. `linked_here` says
    /// that the plan came to it by a link the person made: they went on with it already, so
    /// nothing waits for their yes.
    pub fn of_session(
        row: Row,
        plan: Option<api::local::LocalPlanView>,
        linked_here: bool,
    ) -> Entry {
        let not_approved = !linked_here
            && plan.as_ref().and_then(|p| plan_approval(p.approved))
                == Some(PlanApproval::NotApproved);
        let mine = row.person.is_none();
        let card = match row.group {
            Group::NeedsYou if mine => Some(Card::Stopped),
            Group::NeedsYou => Some(Card::TakeOver),
            _ if mine && not_approved => Some(Card::PlanToApprove),
            Group::YourTurn if mine => Some(Card::YourTurn),
            _ => None,
        };
        let group = match card {
            Some(Card::PlanToApprove) => Group::NeedsYou,
            _ => row.group,
        };
        Entry {
            group,
            card,
            row: Some(row),
            need: None,
            plan,
            repo: None,
        }
    }

    pub fn whose(&self) -> Whose {
        self.row.as_ref().map_or(Whose::Mine, Row::whose)
    }

    fn word(&self) -> Option<SessionWord> {
        self.row.as_ref().and_then(|r| r.session_view.word.known())
    }

    /// The entry's one dot.
    pub fn dot(&self) -> Option<Dot> {
        match (self.card, self.word()) {
            (Some(c), Some(w)) => c.dot(w),
            (Some(Card::TwoVersions | Card::ShareOffer | Card::TeamHasIt), None) => {
                Some(Dot::NeedsAnswer)
            }
            (_, w) => w.and_then(word_dot),
        }
    }
}

/// A key on the Sessions screen, when no text field has the focus and no dialog is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq, HotValue)]
pub enum SessionsKey {
    /// 1 to 9: the selected card's buttons, in the order drawn.
    Number(u8),
    Up,
    Down,
    /// Opens the selected session or project.
    Enter,
    /// Cmd+Z (Ctrl+Z off macOS), while the undo line shows.
    Undo,
}

/// The id of an entry's card or row on the screen: the session's id, or for a project file's
/// card its kind, its project and its file.
pub fn entry_id(e: &Entry) -> String {
    match (&e.row, &e.need, &e.repo) {
        (Some(r), _, _) => r.session.0.clone(),
        (None, None, Some(t)) => format!(
            "repo-{}-{}",
            e.card.map_or("", Card::as_str),
            t.repository.as_str()
        ),
        (None, n, _) => {
            let n = n.as_ref();
            format!(
                "file-{}-{}",
                e.card.map_or("", Card::as_str),
                n.map_or("", |n| n.project.as_str())
            ) + &n
                .and_then(|n| n.path.clone())
                .map(|p| format!("-{p}"))
                .unwrap_or_default()
        }
    }
}

/// A person's round badge on the corner of a provider's tile.
#[derive(Clone, Debug, PartialEq, Eq, HotValue)]
pub struct BadgeProps {
    pub initial: String,
    pub name: String,
    /// The person's own: drawn in ink.
    pub mine: bool,
}

/// The bar of a plan's steps.
#[derive(Clone, Debug, PartialEq, Eq, HotValue)]
pub struct BarProps {
    pub done: u32,
    pub total: u32,
    /// "3 of 6 steps done".
    pub text: String,
}

/// One answer on a card, or a provider to hand over to.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct AnswerProps {
    pub id: String,
    pub label: String,
    /// The number key shown beside it: "1", "2", "3".
    pub key: String,
    pub primary: bool,
    /// The provider's word, for its icon.
    pub agent_word: Option<String>,
    pub action: Action,
    pub enabled: bool,
}

/// A card: a session or a project file that asks for an answer.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct CardProps {
    /// Unique on the screen.
    pub id: String,
    /// The session, when the card is about one.
    pub session: Option<String>,
    /// The provider's word for its tile; `None` for a project file.
    pub agent_word: Option<String>,
    pub badge: Option<BadgeProps>,
    pub title: String,
    /// "You" or the teammate's name, first in the line under the title (teams only).
    pub who: Option<String>,
    /// Provider and project, with the elapsed time shown separately for sessions.
    pub age: Option<String>,
    pub meta: String,
    pub status: String,
    pub tone: Tone,
    /// What happened, in one or two sentences.
    pub text: String,
    /// When a usage limit resets, on a stopped card that knows it: "The limit resets at 18:00.",
    /// or "The limit has reset." once the time has passed.
    pub reset: Option<String>,
    pub bar: Option<BarProps>,
    pub answers: Vec<AnswerProps>,
    /// One line under the buttons: why an answer can't be given now, or why the last one
    /// didn't happen.
    pub note: Option<String>,
    /// The quiet button that puts the card aside ("Not now", "Leave it", "Clear"), numbered
    /// after the answers; on a card put aside, [Bring back].
    pub aside: Option<AnswerProps>,
    pub selected: bool,
    /// The selected card draws the number keys on its buttons; other cards don't.
    pub keys: bool,
    pub spoken: String,
    pub loop_warning: Option<LoopWarningProps>,
    /// The tile's icon when the card is about no session: `None` draws a file.
    pub icon: Option<String>,
}

/// "2 put aside · Show" at the end of the list, and the cards put aside when shown.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct AsideListProps {
    /// "2 put aside".
    pub text: String,
    /// "Show" or "Hide".
    pub toggle: String,
    pub shown: bool,
    /// Each with [Bring back]; empty while not shown.
    pub cards: Vec<CardProps>,
}

/// The line at the bottom of a screen after an answer from a card or a change of a plan: what
/// happened, and [Undo].
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct UndoLineProps {
    /// "Put aside: Fix the login page", "Sharing shop with Acme".
    pub text: String,
    /// "Undo"; "Open plan" when a change of a plan was not saved.
    pub button: Option<LineButtonProps>,
    /// Something went wrong: a screen reader says it at once.
    pub alert: bool,
    /// The close mark. `None`: the line goes by itself, but not while [`Action::PointUndoLine`]
    /// says that the person points at it or that it has the focus. Escape in the line is
    /// [`Action::CloseUndoLine`] in both.
    pub close: Option<LineButtonProps>,
}

/// A button of the line. `label` is also what a screen reader reads.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct LineButtonProps {
    pub label: String,
    pub action: Action,
}

/// A compact row: a session that asks for nothing now.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct LineProps {
    pub session: String,
    pub agent_word: String,
    pub badge: Option<BadgeProps>,
    pub title: String,
    pub is_fallback_title: bool,
    pub who: Option<String>,
    /// "Claude Code · shop".
    pub meta: String,
    /// "Working · step 2 of 3", "Quiet since 11:29".
    pub status: String,
    pub tone: Tone,
    pub pulse: bool,
    pub selected: bool,
    /// How long since its last event: "12m", "2h 5m".
    pub short_time: String,
    pub spoken: String,
    pub loop_warning: Option<LoopWarningProps>,
    /// "Where did you continue?", on a session rondun has that question about.
    pub asks: Option<String>,
}

/// One group of the Sessions screen with its count.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct SessionGroupProps {
    pub group: Group,
    pub title: String,
    pub count: u32,
    pub cards: Vec<CardProps>,
    pub lines: Vec<LineProps>,
}

/// One pill filter above the list.
#[derive(Clone, Debug, PartialEq, Eq, HotValue)]
pub struct PillProps {
    pub filter: Filter,
    pub label: String,
    pub count: u32,
    pub selected: bool,
}

/// One file the selected session changed.
#[derive(Clone, Debug, PartialEq, Eq, HotValue)]
pub struct ChangedFileProps {
    pub path: String,
    /// "edited 14:02"; empty when only the checkpoint lists it.
    pub when: String,
    /// "+31", when the checkpoint counted its lines.
    pub added: Option<String>,
    /// "−0", beside `added`.
    pub removed: Option<String>,
    /// "src/cart.rs, 31 lines added, 0 removed, edited 14:02".
    pub spoken: String,
}

impl ChangedFileProps {
    fn new(path: &str, when: String, counts: Option<(Option<u32>, Option<u32>)>) -> Self {
        let (added, removed) = counts.unwrap_or((None, None));
        let mut spoken = vec![path.to_owned()];
        if let (Some(a), Some(r)) = (added, removed) {
            spoken.push(format!("{a} lines added, {r} removed"));
        }
        if !when.is_empty() {
            spoken.push(when.clone());
        }
        ChangedFileProps {
            path: path.to_owned(),
            when,
            added: added.map(|n| format!("+{n}")),
            removed: removed.map(|n| format!("\u{2212}{n}")),
            spoken: spoken.join(", "),
        }
    }
}

/// The selected session, beside the list in a wide window: its plan, the files it changed,
/// what is saved, and the providers to hand over to.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct SelectedProps {
    pub session: String,
    pub title: String,
    /// "You · Claude Code · shop · 4 min ago".
    pub meta: String,
    pub plan_path: Option<String>,
    /// The plan's full path, for [Open].
    pub plan_full_path: Option<String>,
    /// "Approved", "Not approved yet".
    pub plan_state: Option<String>,
    pub plan_tone: Tone,
    pub steps: Vec<PlanStepProps>,
    pub loading: bool,
    /// The files the session changed, with their line counts where the checkpoint has them.
    pub files: Vec<ChangedFileProps>,
    /// What the counts are, when a file shown has them: "Lines not committed yet at the
    /// checkpoint of 14:02."
    pub files_note: Option<String>,
    /// What is saved: a label and its value.
    pub saved: Vec<(String, String)>,
    pub hand_over: Vec<AnswerProps>,
    /// What the next agent gets, or why there is no hand over.
    pub hand_over_note: String,
    /// "Ask <provider> to review", for a session of your own that waits for you or stopped,
    /// numbered after the selected card's buttons (the same number when the card has it too).
    pub review: Vec<AnswerProps>,
    /// Why the last review asked for did not start.
    pub review_note: Option<String>,
    /// Where its work went on or came from, and the question about it.
    pub link: Option<crate::links::LinkProps>,
}

/// One session in the list of agents of the left panel.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct AgentLineProps {
    pub session: String,
    pub title: String,
    /// "Claude Code · Stopped: usage limit", prefixed by the launcher in shared teams.
    pub meta: String,
    pub tone: Tone,
}

/// One person in the list of agents, with their live sessions.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct AgentPersonProps {
    pub whose: Whose,
    pub name: String,
    pub initial: String,
    pub mine: bool,
    pub count: u32,
    /// The Sessions screen is filtered to this person.
    pub on: bool,
    pub lines: Vec<AgentLineProps>,
}

/// "Agents now", at the bottom of the left panel.
#[derive(Clone, Debug, PartialEq, Default, HotValue)]
pub struct AgentsNowProps {
    /// One entry without a name when nobody else is in the list; else one per person, the
    /// person's own first.
    pub people: Vec<AgentPersonProps>,
    /// Names are shown and toggle the person filter.
    pub by_person: bool,
    /// The five dots and their words.
    pub legend: Vec<(String, Tone)>,
}

/// The first letter of a name, as a capital.
fn initial(name: &str) -> String {
    name.chars()
        .next()
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_default()
}

/// "step 4 of 6": the step the session is on.
fn step_of(done: u32, total: u32) -> String {
    format!("step {} of {total}", (done + 1).min(total))
}

impl AppModel {
    /// The providers that may continue a session of `current`: connected, not `current`, the
    /// machine's choice first.
    pub fn continue_tools(&self, current: Option<Agent>) -> Vec<Agent> {
        let first = self.default_continue_tool(current);
        let mut ready: Vec<Agent> = self
            .tool_views()
            .iter()
            .filter_map(|t| {
                let a = t.tool.known().filter(|a| a.can_launch())?;
                let ok = matches!(
                    t.connection.known(),
                    Some(
                        rules::setup::ConnectionWord::Connected
                            | rules::setup::ConnectionWord::WaitingFirstEvent
                    )
                );
                (ok && Some(a) != current && Some(a) != first).then_some(a)
            })
            .collect();
        ready.sort_by_key(|a| a.label());
        first.into_iter().chain(ready).collect()
    }

    /// The plan the core lists for a session.
    fn plan_view(&self, session: &api::SessionId) -> Option<&api::local::LocalPlanView> {
        self.plans
            .data()
            .and_then(|p| p.plans.iter().find(|v| v.session.as_ref() == Some(session)))
    }

    /// The entries of the Sessions screen, in order, before the pill and person filters: what is
    /// put aside or held for an undo left out.
    pub fn session_entries(&self, rows: &[Row]) -> Vec<Entry> {
        self.all_entries(rows)
            .into_iter()
            .filter(|e| !self.is_aside(e) && !self.is_held(e))
            .collect()
    }

    /// The cards put aside, in the list's order.
    pub fn aside_entries(&self, rows: &[Row]) -> Vec<Entry> {
        self.all_entries(rows)
            .into_iter()
            .filter(|e| self.is_aside(e) && !self.is_held(e))
            .collect()
    }

    /// Every entry of the Sessions screen, in order, with the cards put aside.
    pub fn all_entries(&self, rows: &[Row]) -> Vec<Entry> {
        let mut out: Vec<Entry> = Vec::new();
        for r in rows.iter().filter(|r| r.group != Group::Ended) {
            let plan = self.plan_view(&r.session).cloned();
            // The person already went on with a plan that came here by a link: another tool
            // can't be asked to approve it.
            let linked_here = plan
                .as_ref()
                .is_some_and(|p| self.came_by_link(p, &r.session));
            out.push(Entry::of_session(r.clone(), plan, linked_here));
        }
        out.sort_by(|a, b| {
            let key = |e: &Entry| {
                (
                    e.group,
                    e.card.is_none(),
                    std::cmp::Reverse(e.row.as_ref().map(|r| r.last_event_at)),
                )
            };
            key(a).cmp(&key(b))
        });
        // Project files that ask for an answer go after the sessions that need the person.
        let at = out
            .iter()
            .position(|e| e.group != Group::NeedsYou)
            .unwrap_or(out.len());
        let files: Vec<Entry> = self
            .files
            .needs_in(&self.workspace_filter)
            .into_iter()
            .filter_map(|n| {
                let card = match n.kind {
                    NeedKind::Conflict => Card::TwoVersions,
                    NeedKind::ShareOffer if n.share.is_some() => Card::ShareOffer,
                    _ => return None,
                };
                Some(Entry {
                    group: Group::NeedsYou,
                    card: Some(card),
                    row: None,
                    need: Some(n),
                    plan: None,
                    repo: None,
                })
            })
            // A repository a team already has asks once where to work on it.
            .chain(self.team_copy_needs().into_iter().map(|t| Entry {
                group: Group::NeedsYou,
                card: Some(Card::TeamHasIt),
                row: None,
                need: None,
                plan: None,
                repo: Some(t),
            }))
            .collect();
        out.splice(at..at, files);
        out
    }

    /// The entries the screen shows now: the person filter and then the pill filter.
    pub fn visible_entries(&self, entries: Vec<Entry>) -> Vec<Entry> {
        entries
            .into_iter()
            .filter(|e| self.person_filter.as_ref().is_none_or(|p| &e.whose() == p))
            .filter(|e| self.sessions_filter.group().is_none_or(|g| e.group == g))
            .collect()
    }

    /// Until when a stopped card of the person's own may wait: its usage limit's reset time,
    /// while that is still ahead.
    pub fn wait_until(&self, e: &Entry) -> Option<Millis> {
        if e.card != Some(Card::Stopped) {
            return None;
        }
        let at = Millis::from(e.row.as_ref()?.session_view.limit_resets_at?);
        at.is_after(self.now).then_some(at)
    }

    /// A system notification when the usage limit of the person's own stopped session resets,
    /// once per session and time, and only when the app sees the time come (within
    /// [`LIMIT_NOTICE_WITHIN`]), never for one long past when the app opens.
    pub(crate) fn notify_limit_resets(&mut self, out: &mut Vec<crate::app::Out>, now: Millis) {
        for r in self.filtered_rows() {
            let Some(at) = r.session_view.limit_resets_at.map(Millis::from) else {
                continue;
            };
            let stopped = r.session_view.word.known() == Some(SessionWord::Stopped);
            if r.person.is_some()
                || r.continued.is_some()
                || !stopped
                || at.is_after(now)
                || now - at > LIMIT_NOTICE_WITHIN
                || !self.limit_notified.insert((r.session.clone(), at.0))
            {
                continue;
            }
            out.push(crate::app::Out::Notify {
                title: format!("{}: the limit has reset", r.tool),
                body: format!("{} can continue.", r.title),
                tag: crate::notifications::session_tag(&r.session),
                action: None,
            });
        }
    }

    /// The session selected on the Sessions screen, when the list still shows it.
    pub(crate) fn keep_selection(&mut self, out: &mut Vec<crate::app::Out>) {
        if self.screen != Screen::Section(Section::Now) {
            return;
        }
        let rows = self.filtered_rows();
        let entries = self.visible_entries(self.session_entries(&rows));
        if let Some(id) = &self.selected_file {
            if entries
                .iter()
                .any(|e| e.row.is_none() && &entry_id(e) == id)
            {
                return;
            }
            self.selected_file = None;
        }
        let visible: Vec<api::SessionId> = entries
            .into_iter()
            .filter_map(|e| e.row.map(|r| r.session))
            .collect();
        if self
            .selected
            .as_ref()
            .is_some_and(|w| visible.contains(&w.session))
        {
            return;
        }
        match visible.into_iter().next() {
            Some(s) => self.select_session(out, s),
            None => self.selected = None,
        }
    }

    /// Selects a session on the Sessions screen and reads its plan and its files.
    pub(crate) fn select_session(&mut self, out: &mut Vec<crate::app::Out>, s: api::SessionId) {
        self.selected_file = None;
        if self.selected.as_ref().is_some_and(|w| w.session == s) {
            return;
        }
        self.selected = Some(WorkScreen {
            session: s.clone(),
            cont: crate::work::Continue::Closed,
            tab: crate::work::WorkTab::Plan,
            return_to: Section::Now,
            plan: crate::load::Load::Idle,
            workspace: crate::load::Load::Idle,
        });
        let now = self.now;
        self.read_session_plan(out, &s, now);
        self.read_session_workspace(out, &s, now);
    }

    fn has_teammates(&self, rows: &[Row]) -> bool {
        rows.iter()
            .any(|r| r.group != Group::Ended && r.person.is_some())
    }

    fn badge(&self, r: &Row, teams: bool) -> Option<BadgeProps> {
        teams.then(|| match &r.person {
            Some(name) => BadgeProps {
                initial: initial(name),
                name: name.clone(),
                mine: false,
            },
            None => BadgeProps {
                initial: initial(
                    self.account
                        .signed_in()
                        .map_or("You", |me| me.person.name.as_str()),
                ),
                name: "You".into(),
                mine: true,
            },
        })
    }

    /// The status a session's card or row shows.
    fn status(&self, e: &Entry, r: &Row) -> String {
        match e.card {
            Some(Card::PlanToApprove) => Card::PlanToApprove.label().into(),
            _ if r.session_view.word.known() == Some(SessionWord::Working) => {
                match self.plan_counts(r) {
                    Some((done, total)) => format!("{} · {}", r.style.word, step_of(done, total)),
                    None => r.style.word.clone(),
                }
            }
            _ => r.style.word.clone(),
        }
    }

    /// The session's plan steps: done, and all (dropped ones aside).
    fn plan_counts(&self, r: &Row) -> Option<(u32, u32)> {
        let s = self
            .sessions_summary
            .data()
            .and_then(|s| s.sessions.iter().find(|x| x.session == r.session))
            .and_then(|s| s.plan.as_ref())
            .or_else(|| self.plan_view(&r.session).map(|p| &p.summary))?;
        let total = s.done + s.in_progress + s.pending;
        (total > 0).then_some((s.done, total))
    }

    fn loop_warning_of(&self, r: &Row) -> Option<LoopWarningProps> {
        let busy = self.loop_busy.contains_key(&r.session);
        let error = self
            .loop_error
            .as_ref()
            .filter(|(s, _)| s == &r.session)
            .map(|(_, e)| e.as_str());
        // A live warning shows only on a working session (or while its action is in flight).
        crate::saved::loop_warning(&r.tool, self.loop_of(&r.session), busy, error)
            .filter(|_| r.group == Group::Working || busy)
    }

    fn may_continue(&self, r: &Row) -> bool {
        r.can_continue() && self.connection.may_write() && self.offers_continue()
    }

    /// The answers of a session's card.
    fn session_answers(&self, e: &Entry, r: &Row) -> Vec<AnswerProps> {
        let open = |label: &str| AnswerProps {
            id: format!("open-{}", r.session.0),
            label: label.into(),
            key: String::new(),
            primary: true,
            agent_word: None,
            action: Action::OpenWork(r.session.0.clone()),
            enabled: true,
        };
        let mut answers = match e.card {
            Some(c @ (Card::Stopped | Card::TakeOver)) if self.may_continue(r) => {
                let verb = if c == Card::TakeOver {
                    "Take it over in"
                } else {
                    "Continue in"
                };
                let mut tools = self.continue_tools(r.excluded_provider(self.now));
                // Keep the original provider visible even when the card has fewer
                // buttons than there are connected providers.
                if let Some(i) = tools
                    .iter()
                    .position(|a| Some(*a) == r.session_view.agent.known())
                    && i >= MAX_PROVIDERS
                {
                    tools.swap(i, MAX_PROVIDERS - 1);
                }
                if tools.is_empty() {
                    // No other provider is ready: the button opens the session's hand over,
                    // which says what is missing.
                    vec![AnswerProps {
                        id: format!("continue-{}", r.session.0),
                        label: if c == Card::TakeOver {
                            "Take it over".into()
                        } else {
                            "Continue".into()
                        },
                        key: String::new(),
                        primary: true,
                        agent_word: None,
                        action: Action::QuickContinue {
                            session: r.session.0.clone(),
                            tool: None,
                        },
                        enabled: true,
                    }]
                } else {
                    tools
                        .into_iter()
                        .take(MAX_PROVIDERS)
                        .enumerate()
                        .map(|(i, a)| AnswerProps {
                            id: format!("continue-{}-{}", a.as_str(), r.session.0),
                            label: format!("{verb} {}", a.label()),
                            key: String::new(),
                            primary: i == 0,
                            agent_word: Some(a.as_str().into()),
                            action: Action::QuickContinue {
                                session: r.session.0.clone(),
                                tool: Some(a.as_str().into()),
                            },
                            enabled: true,
                        })
                        .collect()
                }
            }
            Some(Card::YourTurn) => {
                let mut v = vec![open("Open")];
                v.extend(self.review_answers(r, e.card, ReviewSpot::Card));
                v
            }
            Some(Card::PlanToApprove) => {
                let mut v = Vec::new();
                if let Some(p) = &e.plan {
                    v.push(AnswerProps {
                        id: format!("plan-{}", r.session.0),
                        label: "Open the plan".into(),
                        key: String::new(),
                        primary: true,
                        agent_word: None,
                        action: Action::OpenPlanFile(
                            p.project.id.as_str().into(),
                            p.file.as_str().into(),
                        ),
                        enabled: true,
                    });
                }
                v
            }
            _ => Vec::new(),
        };
        if answers.is_empty() {
            answers.push(open("Open"));
        }
        answers
    }

    /// "Ask <provider> to review" for a session whose card is `card`, at `spot`: one button per
    /// provider ready here that is not the session's own (`rules::attention`). The keys are set
    /// where the buttons are drawn.
    fn review_answers(&self, r: &Row, card: Option<Card>, spot: ReviewSpot) -> Vec<AnswerProps> {
        if r.person.is_some() || !offers_review(card, spot) {
            return Vec::new();
        }
        let own = r.session_view.agent.known();
        reviewers(own, self.continue_tools(own))
            .into_iter()
            .take(MAX_PROVIDERS)
            .map(|a| AnswerProps {
                id: match spot {
                    ReviewSpot::Card => format!("review-{}-{}", a.as_str(), r.session.0),
                    ReviewSpot::Pane => format!("pane-review-{}", a.as_str()),
                },
                label: review_label(a),
                key: String::new(),
                primary: false,
                agent_word: Some(a.as_str().into()),
                action: Action::AskReview {
                    session: r.session.0.clone(),
                    tool: a.as_str().into(),
                },
                enabled: self.review_busy.is_none() && self.connection.may_write(),
            })
            .collect()
    }

    /// Why the last review asked for this session did not start.
    fn review_error_of(&self, session: &api::SessionId) -> Option<String> {
        self.review_error
            .as_ref()
            .filter(|(s, _)| s == session)
            .map(|(_, e)| e.clone())
    }

    /// The sentence of a session's card.
    fn session_text(&self, e: &Entry, r: &Row, now: Millis) -> String {
        let steps = self.plan_counts(r);
        let at = steps.map(|(d, t)| step_of(d, t));
        let quiet = r.session_view.word.known() == Some(SessionWord::Quiet);
        let saved = r
            .item_view
            .as_ref()
            .and_then(|i| i.saved_work_at)
            .map(|at| format!(" The work was saved at {}.", hh_mm(at.into(), self.offset)))
            .unwrap_or_default();
        match e.card {
            Some(Card::Stopped) => {
                let what = match (&at, quiet) {
                    (Some(at), false) => format!("It stopped at {at}."),
                    (None, false) => "It stopped.".into(),
                    (Some(at), true) => format!("It went quiet at {at} while holding its work."),
                    (None, true) => "It went quiet while holding its work.".into(),
                };
                format!("{what}{saved}")
            }
            Some(Card::TakeOver) => {
                let who = r.person.as_deref().unwrap_or("A teammate");
                let what = match (&at, quiet) {
                    (Some(at), false) => format!("{who}'s session stopped at {at}."),
                    (None, false) => format!("{who}'s session stopped."),
                    (Some(at), true) => format!("{who}'s session went quiet at {at}."),
                    (None, true) => format!("{who}'s session went quiet."),
                };
                format!("{what} You may take it over.{saved}")
            }
            Some(Card::PlanToApprove) => {
                let n = e
                    .plan
                    .as_ref()
                    .map(|p| p.summary.done + p.summary.in_progress + p.summary.pending)
                    .unwrap_or(0);
                match n {
                    0 => format!("The plan is not approved yet. Answer it in {}.", r.tool),
                    1 => format!(
                        "The plan has 1 step and is not approved yet. Answer it in {}.",
                        r.tool
                    ),
                    n => format!(
                        "The plan has {n} steps and is not approved yet. Answer it in {}.",
                        r.tool
                    ),
                }
            }
            Some(Card::YourTurn) => format!(
                "It ended its turn {} ago and waits for your next message.",
                length(now - r.last_event_at)
            ),
            _ => String::new(),
        }
    }

    fn bar(&self, r: &Row) -> Option<BarProps> {
        self.plan_counts(r).map(|(done, total)| BarProps {
            done,
            total,
            text: format!("{done} of {total} steps done"),
        })
    }

    fn meta(r: &Row, when: Option<String>) -> String {
        let place = if r.project == r.repo_name || r.repo_name.is_empty() {
            r.project.clone()
        } else {
            format!("{} / {}", r.project, r.repo_name)
        };
        match when {
            Some(w) => format!("{} · {place} · {w}", r.tool),
            None => format!("{} · {place}", r.tool),
        }
    }

    /// "4 min ago", or "just now" under a minute.
    fn ago(now: Millis, at: Millis) -> String {
        if now - at < Millis(60_000) {
            "just now".into()
        } else {
            format!("{} ago", length(now - at))
        }
    }

    fn who(r: &Row, teams: bool) -> Option<String> {
        teams.then(|| r.person.clone().unwrap_or_else(|| "You".into()))
    }

    fn card_props(&self, e: &Entry, teams: bool, now: Millis) -> CardProps {
        let mut c = self.card_props_only(e, teams, now);
        let until = self.wait_until(e);
        if let Some((card, subject, mark)) = self.aside_of(e)
            && let Some(label) = card
                .aside_word()
                .map(|w| w.label().to_owned())
                .or_else(|| wait_until_label(until?, now, self.offset.0))
        {
            c.aside = Some(AnswerProps {
                id: format!("aside-{}", c.id),
                label,
                key: (c.answers.len() + 1).to_string(),
                primary: false,
                agent_word: None,
                action: Action::PutAside {
                    card: card.as_str().into(),
                    subject,
                    mark,
                    title: c.title.clone(),
                    until: until.map(|u| u.0),
                },
                enabled: self.connection.may_write(),
            });
        }
        c.keys = c.selected;
        c
    }

    /// A card put aside, as the list shows it after "Show": its words, and [Bring back].
    fn aside_card_props(&self, e: &Entry, teams: bool, now: Millis) -> CardProps {
        let mut c = self.card_props_only(e, teams, now);
        c.answers.clear();
        c.selected = false;
        if let Some((card, subject, _)) = self.aside_of(e) {
            c.aside = Some(AnswerProps {
                id: format!("bring-back-{}", c.id),
                label: AsideWord::BringBack.label().into(),
                key: String::new(),
                primary: false,
                agent_word: None,
                action: Action::BringBack {
                    card: card.as_str().into(),
                    subject,
                },
                enabled: self.connection.may_write(),
            });
        }
        c
    }

    fn card_props_only(&self, e: &Entry, teams: bool, now: Millis) -> CardProps {
        let selected = |s: &api::SessionId| self.selected.as_ref().is_some_and(|w| &w.session == s);
        let tone = dot_tone(e.dot());
        let mut answers = match (&e.row, &e.need, &e.repo) {
            (Some(r), _, _) => self.session_answers(e, r),
            (None, Some(n), _) => self.file_answers(e, n),
            (None, None, Some(t)) => self.team_copy_answers(t),
            (None, None, None) => Vec::new(),
        };
        for (i, a) in answers.iter_mut().enumerate() {
            a.key = (i + 1).to_string();
            a.enabled = a.enabled && (self.connection.may_write() || is_open(&a.action));
        }
        match (&e.row, &e.need) {
            (Some(r), _) => {
                let status = self.status(e, r);
                CardProps {
                    id: r.session.0.clone(),
                    session: Some(r.session.0.clone()),
                    agent_word: Some(r.session_view.agent.as_str().to_owned()),
                    badge: self.badge(r, teams),
                    title: r.title.clone(),
                    who: Self::who(r, teams),
                    meta: Self::meta(r, None),
                    age: Some(Self::ago(now, r.last_event_at)),
                    spoken: format!("{status}, {}, {}", r.title, r.tool),
                    status,
                    tone,
                    text: self.session_text(e, r, now),
                    reset: (e.card == Some(Card::Stopped))
                        .then_some(r.session_view.limit_resets_at)
                        .flatten()
                        .map(|at| limit_reset_line(at.into(), now, self.offset.0)),
                    bar: self.bar(r),
                    answers,
                    note: self.review_error_of(&r.session),
                    aside: None,
                    selected: selected(&r.session),
                    keys: false,
                    loop_warning: self.loop_warning_of(r),
                    icon: None,
                }
            }
            (None, None) if e.repo.is_some() => {
                let t = e.repo.as_ref().expect("checked above");
                let status = e.card.map_or("", Card::label).to_owned();
                let id = entry_id(e);
                let title = AppModel::team_copy_title(t);
                CardProps {
                    selected: self.selected_file.as_ref() == Some(&id),
                    id,
                    session: None,
                    age: None,
                    agent_word: None,
                    badge: None,
                    who: None,
                    meta: format!("{} · {}", t.name, t.folder),
                    spoken: format!("{status}, {title}"),
                    title,
                    status,
                    tone,
                    text: String::new(),
                    reset: None,
                    bar: None,
                    answers,
                    note: self.team_copy_note(t),
                    aside: None,
                    keys: false,
                    loop_warning: None,
                    icon: Some("repo".into()),
                }
            }
            (None, need) => {
                let n = need.as_ref();
                let project = n.map(|n| n.project_name.clone()).unwrap_or_default();
                let (title, text) = match (e.card, n) {
                    (Some(Card::TwoVersions), Some(n)) => (
                        format!(
                            "{} has two versions",
                            n.path.clone().unwrap_or_else(|| project.clone())
                        ),
                        two_versions_text(&project, n.copy.as_ref().is_some_and(|c| c.made_here)),
                    ),
                    (Some(Card::ShareOffer), Some(n)) => (
                        format!(
                            "Share project {project} with {}?",
                            n.share.as_ref().map_or("the team", |t| t.name.as_str())
                        ),
                        n.text.clone(),
                    ),
                    _ => (
                        project.clone(),
                        n.map(|n| n.text.clone()).unwrap_or_default(),
                    ),
                };
                let status = e.card.map_or("", Card::label).to_owned();
                let id = entry_id(e);
                CardProps {
                    selected: self.selected_file.as_ref() == Some(&id),
                    id,
                    session: None,
                    age: None,
                    agent_word: None,
                    badge: None,
                    who: None,
                    meta: format!("Project files · {project}"),
                    spoken: format!("{status}, {title}"),
                    title,
                    status,
                    tone,
                    text,
                    reset: None,
                    bar: None,
                    answers,
                    note: n.and_then(|n| self.file_note(e, n)),
                    aside: None,
                    keys: false,
                    loop_warning: None,
                    icon: None,
                }
            }
        }
    }

    /// The line under the buttons of a project file's card: for a share, why the last one
    /// didn't happen; for two versions, why the last answer didn't happen, why none can be
    /// given now, or why one of them can't.
    fn file_note(&self, e: &Entry, n: &Need) -> Option<String> {
        if e.card == Some(Card::ShareOffer) {
            // Why the last share didn't happen: the core's answer, or the team's refusal.
            return self.files.share_said(&n.project).or_else(|| {
                self.files
                    .project(&n.project)
                    .and_then(crate::files::share_refused_line)
            });
        }
        if e.card != Some(Card::TwoVersions) {
            return None;
        }
        let c = n.copy.as_ref()?;
        self.files
            .resolve_said(&n.project, &c.id)
            .or_else(|| {
                self.connection
                    .may_write()
                    .then(|| self.copy_blocked(&n.project))
                    .flatten()
                    .map(str::to_owned)
            })
            .or_else(|| c.answers.iter().find_map(|a| a.reason.clone()))
    }

    /// [Keep mine] [Keep theirs] [Keep both], or [Use the copy] [Keep the file] [Keep both]
    /// when this machine didn't make the copy: the answers the core offers, each held for the
    /// undo when pressed.
    fn copy_answers(&self, n: &Need) -> Vec<AnswerProps> {
        let Some(c) = &n.copy else {
            return Vec::new();
        };
        let blocked = self.copy_blocked(&n.project).is_some();
        c.answers
            .iter()
            .filter_map(|a| {
                let answer = a.answer.known()?;
                Some(AnswerProps {
                    id: format!("{}-{}", answer.as_str(), c.id.as_str()),
                    label: answer.button(c.made_here).into(),
                    key: String::new(),
                    // Keep both loses nothing: it stands out.
                    primary: answer == CopyAnswer::KeepBoth,
                    agent_word: None,
                    action: Action::HoldResolve {
                        project: n.project.as_str().to_owned(),
                        copy: c.id.as_str().to_owned(),
                        answer: answer.as_str().to_owned(),
                    },
                    enabled: a.allowed && !blocked,
                })
            })
            .collect()
    }

    fn file_answers(&self, e: &Entry, n: &Need) -> Vec<AnswerProps> {
        let id = n.project.as_str().to_owned();
        let mut v = Vec::new();
        match e.card {
            Some(Card::TwoVersions) => {
                v.extend(self.copy_answers(n));
                if let Some(path) = &n.reveal {
                    v.push(AnswerProps {
                        id: format!("reveal-{id}-{}", n.path.clone().unwrap_or_default()),
                        label: "Show both in the folder".into(),
                        key: String::new(),
                        primary: v.is_empty(),
                        agent_word: None,
                        action: Action::RevealPath(path.clone()),
                        enabled: true,
                    });
                }
            }
            Some(Card::ShareOffer) => {
                if let Some(team) = &n.share {
                    v.push(AnswerProps {
                        id: format!("share-{id}"),
                        label: format!("Share with {}", team.name),
                        key: String::new(),
                        primary: true,
                        agent_word: None,
                        // Held: sent only when the time to undo it is over.
                        action: Action::HoldShare(id.clone(), team.id.as_str().into()),
                        enabled: !self.files.share_busy(&n.project),
                    });
                }
            }
            _ => {}
        }
        v.push(AnswerProps {
            id: format!("project-{id}-{}", e.card.map_or("", Card::as_str)),
            label: "Open the project".into(),
            key: String::new(),
            primary: v.is_empty(),
            agent_word: None,
            action: Action::OpenProject(id),
            enabled: true,
        });
        v
    }

    fn line_props(&self, e: &Entry, r: &Row, teams: bool, now: Millis) -> LineProps {
        let status = self.status(e, r);
        let asks = self.link_mark(r);
        LineProps {
            session: r.session.0.clone(),
            agent_word: r.session_view.agent.as_str().to_owned(),
            badge: self.badge(r, teams),
            title: r.title.clone(),
            is_fallback_title: r.is_fallback_title,
            who: Self::who(r, teams),
            meta: Self::meta(r, None),
            spoken: match &asks {
                Some(asks) => format!("{status}, {}, {}, {asks}", r.title, r.tool),
                None => format!("{status}, {}, {}", r.title, r.tool),
            },
            status,
            tone: dot_tone(e.dot()),
            pulse: r.style.mark == crate::style::Mark::Pulse && !self.reduce_motion,
            selected: self
                .selected
                .as_ref()
                .is_some_and(|w| w.session == r.session),
            short_time: r.short_since(now),
            loop_warning: self.loop_warning_of(r),
            asks,
        }
    }

    /// The groups, pills, summary and selected session of the Sessions screen.
    pub fn sessions_screen(&self, rows: &[Row], now: Millis) -> SessionsScreen {
        let teams = self.has_teammates(rows);
        let entries = self.session_entries(rows);
        let mine_or_all: Vec<Entry> = entries
            .into_iter()
            .filter(|e| self.person_filter.as_ref().is_none_or(|p| &e.whose() == p))
            .collect();
        let count = |g: Option<Group>| {
            mine_or_all
                .iter()
                .filter(|e| g.is_none_or(|g| e.group == g))
                .count() as u32
        };
        // Their turn gets a pill only when it has something in it (or is the one chosen).
        let pills = Filter::ALL
            .iter()
            .map(|f| PillProps {
                filter: *f,
                label: f.label().into(),
                count: count(f.group()),
                selected: self.sessions_filter == *f,
            })
            .filter(|p| p.filter != Filter::TheirTurn || p.count > 0 || p.selected)
            .collect();
        let needs = count(Some(Group::NeedsYou));
        let whose = match &self.person_filter {
            None => String::new(),
            Some(Whose::Mine) => "Your sessions · ".into(),
            Some(Whose::Teammate(n)) => format!("{n}'s sessions · "),
        };
        // Only the counts that are not zero: "2 need you · 1 working".
        let mut parts: Vec<String> = Vec::new();
        match needs {
            0 => {}
            1 => parts.push("1 needs you".into()),
            n => parts.push(format!("{n} need you")),
        }
        let turn = count(Some(Group::YourTurn));
        if turn > 0 {
            parts.push(format!("{turn} your turn"));
        }
        let working = count(Some(Group::Working));
        if working > 0 {
            parts.push(format!("{working} working"));
        }
        let summary = match (parts.is_empty(), whose.is_empty()) {
            (true, true) => "Nothing needs you".to_owned(),
            (true, false) => format!("{whose}nothing needs you"),
            (false, _) => format!("{whose}{}", parts.join(" · ")),
        };
        let mut groups: Vec<SessionGroupProps> = Vec::new();
        for e in mine_or_all
            .iter()
            .filter(|e| self.sessions_filter.group().is_none_or(|g| e.group == g))
        {
            if groups.last().is_none_or(|g| g.title != e.group.title()) {
                groups.push(SessionGroupProps {
                    group: e.group,
                    title: e.group.title().into(),
                    count: count(Some(e.group)),
                    cards: Vec::new(),
                    lines: Vec::new(),
                });
            }
            let g = groups.last_mut().expect("pushed above");
            match (&e.card, &e.row) {
                (Some(_), _) => g.cards.push(self.card_props(e, teams, now)),
                (None, Some(r)) => g.lines.push(self.line_props(e, r, teams, now)),
                (None, None) => {}
            }
        }
        let aside: Vec<Entry> = self
            .aside_entries(rows)
            .into_iter()
            .filter(|e| self.person_filter.as_ref().is_none_or(|p| &e.whose() == p))
            .collect();
        let aside = (!aside.is_empty()).then(|| AsideListProps {
            text: aside_count(aside.len()),
            toggle: if self.show_aside {
                AsideWord::Hide
            } else {
                AsideWord::Show
            }
            .label()
            .into(),
            shown: self.show_aside,
            cards: if self.show_aside {
                aside
                    .iter()
                    .map(|e| self.aside_card_props(e, teams, now))
                    .collect()
            } else {
                Vec::new()
            },
        });
        let selected = self.selected_props(rows, teams, now).map(|mut sel| {
            let card = groups.iter().flat_map(|g| &g.cards).find(|c| c.selected);
            number_pane_reviews(&mut sel.review, card);
            sel
        });
        SessionsScreen {
            aside,
            undo: self.undo_line_props(now),
            summary,
            person: self.person_filter.as_ref().map(|p| match p {
                Whose::Mine => "You".to_owned(),
                Whose::Teammate(n) => n.clone(),
            }),
            pills,
            groups,
            selected,
            has_teammates: teams,
        }
    }

    fn selected_props(&self, rows: &[Row], teams: bool, now: Millis) -> Option<SelectedProps> {
        let w = self.selected.as_ref()?;
        let r = rows.iter().find(|r| r.session == w.session)?;
        let work = self.work_props(w, now);
        let plan = &work.plan_detail;
        let approval = self
            .plan_view(&r.session)
            .and_then(|p| plan_approval(p.approved));
        let approval = approval.or_else(|| plan_approval(plan.approved));
        let edited = |at: Millis| format!("edited {}", hh_mm(at, self.offset));
        // The core's list first: what the session edited and what its checkpoint holds, with
        // counts. Then what the board says it edited, then the project files it wrote.
        let changed = w
            .workspace
            .data()
            .map(|ws| (ws.changed.as_slice(), ws.counted_at))
            .unwrap_or((&[], None));
        let mut files: Vec<ChangedFileProps> = changed
            .0
            .iter()
            .take(FILES_SHOWN)
            .map(|f| {
                ChangedFileProps::new(
                    &f.path,
                    f.at.map(|at| edited(at.into())).unwrap_or_default(),
                    Some((f.added, f.removed)),
                )
            })
            .collect();
        if files.is_empty() {
            files = r
                .session_view
                .touched
                .iter()
                .take(FILES_SHOWN)
                .map(|t| ChangedFileProps::new(&t.path, edited(t.at.into()), None))
                .collect();
        }
        if files.is_empty() {
            files = work
                .workspace_detail
                .activity
                .iter()
                .filter(|a| a.access == "write")
                .take(FILES_SHOWN)
                .map(|a| ChangedFileProps::new(&a.path, format!("written {}", a.when), None))
                .collect();
        }
        let files_note = changed
            .1
            .filter(|_| files.iter().any(|f| f.added.is_some()))
            .map(|at| {
                format!(
                    "Lines not committed yet at the checkpoint of {}.",
                    hh_mm(at.into(), self.offset)
                )
            });
        let mut saved = Vec::new();
        if let Some(at) = r.item_view.as_ref().and_then(|i| i.saved_work_at) {
            saved.push((
                "Checkpoint".to_owned(),
                format!(
                    "{}, with the changes that are not committed",
                    hh_mm(at.into(), self.offset)
                ),
            ));
        }
        if let Some(path) = &plan.file_path {
            saved.push(("Plan".to_owned(), path.clone()));
        }
        let may = self.may_continue(r) || (work.can_continue && r.person.is_none());
        let hand_over: Vec<AnswerProps> = if may {
            self.continue_tools(r.excluded_provider(self.now))
                .into_iter()
                .map(|a| AnswerProps {
                    id: format!("hand-over-{}", a.as_str()),
                    label: a.label().into(),
                    key: String::new(),
                    primary: false,
                    agent_word: Some(a.as_str().into()),
                    action: Action::QuickContinue {
                        session: r.session.0.clone(),
                        tool: Some(a.as_str().into()),
                    },
                    enabled: true,
                })
                .collect()
        } else {
            Vec::new()
        };
        let hand_over_note = if hand_over
            .iter()
            .any(|a| a.agent_word.as_deref() == Some(r.session_view.agent.as_str()))
        {
            format!(
                "{} reopens the original conversation. Other providers start from the saved work.",
                r.tool
            )
        } else if !hand_over.is_empty() {
            "The next agent gets the plan, the code as it is and a summary. It does not get the conversation.".to_owned()
        } else if !work.cont.allowed && !work.cont.refused.is_empty() {
            work.cont.refused.clone()
        } else if !self.connection.may_write() {
            "rondun on this computer is not answering, so nothing can be handed over now.".into()
        } else {
            "No other provider is connected to hand this session over to.".into()
        };
        let card = self
            .all_entries(rows)
            .into_iter()
            .find(|e| e.row.as_ref().is_some_and(|x| x.session == r.session))
            .and_then(|e| e.card);
        let review = self.review_answers(r, card, ReviewSpot::Pane);
        let who = Self::who(r, teams);
        Some(SelectedProps {
            session: r.session.0.clone(),
            title: r.title.clone(),
            meta: match who {
                Some(w) => format!(
                    "{w} · {}",
                    Self::meta(r, Some(Self::ago(now, r.last_event_at)))
                ),
                None => Self::meta(r, Some(Self::ago(now, r.last_event_at))),
            },
            plan_path: plan.file_path.clone(),
            plan_full_path: plan.full_path.clone(),
            plan_state: approval.map(|a| a.label().to_owned()),
            plan_tone: match approval {
                Some(PlanApproval::Approved) => Tone::Ok,
                Some(PlanApproval::NotApproved) => Tone::Warn,
                None => Tone::Off,
            },
            steps: plan.steps.clone(),
            loading: plan.loading,
            files,
            files_note,
            saved,
            hand_over,
            hand_over_note,
            review,
            review_note: self.review_error_of(&r.session),
            link: work.link.clone(),
        })
    }

    /// "Agents now": every live session with its dot, by person in a team.
    pub fn agents_now(&self) -> AgentsNowProps {
        let rows = self.filtered_rows();
        let teams = self.has_teammates(&rows);
        // A teammate's live session also identifies a shared workspace while the roster loads.
        let shared: std::collections::BTreeSet<_> = rows
            .iter()
            .filter(|r| r.group != Group::Ended && r.person.is_some())
            .map(|r| self.repo_team(&r.repository))
            .collect();
        // Every live session, put aside or not: this is the list of agents, not of what asks.
        let entries: Vec<Entry> = self
            .all_entries(&rows)
            .into_iter()
            .filter(|e| e.row.is_some())
            .collect();
        let mut people: Vec<AgentPersonProps> = Vec::new();
        let mut whose: Vec<Whose> = entries.iter().map(Entry::whose).collect();
        whose.sort_by_key(|w| match w {
            Whose::Mine => (false, String::new()),
            Whose::Teammate(n) => (true, n.to_lowercase()),
        });
        whose.dedup();
        if teams && !whose.contains(&Whose::Mine) {
            whose.insert(0, Whose::Mine);
        }
        if whose.is_empty() {
            whose.push(Whose::Mine);
        }
        for w in whose {
            let lines: Vec<AgentLineProps> = entries
                .iter()
                .filter(|e| e.whose() == w)
                .filter_map(|e| {
                    let r = e.row.as_ref()?;
                    let team = self.repo_team(&r.repository);
                    let show_name = team
                        .as_ref()
                        .and_then(|id| self.agent_team_sizes.get(id))
                        .and_then(|size| size.data())
                        .map_or_else(|| shared.contains(&team), |count| *count > 1);
                    let mut meta = format!("{} · {}", r.tool, self.status(e, r));
                    if show_name
                        && let Some(person) = &r.session_view.person
                        && !person.name.is_empty()
                    {
                        meta = format!("{} · {meta}", person.name);
                    }
                    Some(AgentLineProps {
                        session: r.session.0.clone(),
                        title: r.title.clone(),
                        meta,
                        tone: dot_tone(e.dot()),
                    })
                })
                .collect();
            let name = match &w {
                Whose::Mine => "You".to_owned(),
                Whose::Teammate(n) => n.clone(),
            };
            let me = self
                .account
                .signed_in()
                .map_or("You", |me| me.person.name.as_str());
            people.push(AgentPersonProps {
                initial: initial(if w == Whose::Mine { me } else { &name }),
                mine: w == Whose::Mine,
                count: lines.len() as u32,
                on: self.person_filter.as_ref() == Some(&w),
                whose: w,
                name,
                lines,
            });
        }
        AgentsNowProps {
            people,
            by_person: teams,
            legend: Dot::ALL
                .iter()
                .map(|d| (d.label().to_owned(), dot_tone(Some(*d))))
                .collect(),
        }
    }
}

/// Numbers the review buttons of the selected session's pane for the keys: the number of the
/// selected card's button that does the same, else the numbers after the card's buttons, in
/// the order [`pane_buttons`] presses them.
fn number_pane_reviews(review: &mut [AnswerProps], card: Option<&CardProps>) {
    let on_card: Vec<&AnswerProps> = card
        .map(|c| c.answers.iter().chain(&c.aside).collect())
        .unwrap_or_default();
    let mut next = on_card.len();
    for a in review.iter_mut() {
        a.key = match on_card.iter().find(|b| b.action == a.action) {
            Some(b) => b.key.clone(),
            None => {
                next += 1;
                next.to_string()
            }
        };
    }
}

/// The buttons the number keys press while `card` is selected: its answers, its quiet button,
/// then the review buttons of the pane that the card does not have.
pub(crate) fn pane_buttons(card: CardProps, pane: Option<SelectedProps>) -> Vec<AnswerProps> {
    let extra: Vec<AnswerProps> = pane
        .map(|p| p.review)
        .unwrap_or_default()
        .into_iter()
        .filter(|a| !card.answers.iter().any(|b| b.action == a.action))
        .collect();
    card.answers
        .into_iter()
        .chain(card.aside)
        .chain(extra)
        .collect()
}

fn is_open(a: &Action) -> bool {
    matches!(
        a,
        Action::OpenWork(_)
            | Action::OpenPlanFile(..)
            | Action::OpenProject(_)
            | Action::RevealPath(_)
    )
}

/// What the Sessions screen's model gives `now_props`.
pub struct SessionsScreen {
    pub aside: Option<AsideListProps>,
    pub undo: Option<UndoLineProps>,
    pub summary: String,
    pub person: Option<String>,
    pub pills: Vec<PillProps>,
    pub groups: Vec<SessionGroupProps>,
    pub selected: Option<SelectedProps>,
    pub has_teammates: bool,
}
