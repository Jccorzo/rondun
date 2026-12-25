//! Plans: every plan on this machine, from every tool, in one list. How they stand to each other
//! and the words for it come from `rules::plan_order`, asked once for the whole list; the app adds
//! what only it knows: the tool, the step a plan is at, the time, the session's tag, and which tool
//! Start would run. Built from the core's `local_plans` and the boards' sessions; nothing here is
//! stored.

use std::cmp::Reverse;
use std::collections::HashSet;

use api::ProjectFileId;
use api::local::{LocalPlanView, PlanSummary};
use hot_ui::HotValue;
use rules::plan_lines::PlanLines;
use rules::plan_order::{
    self, Button, OnIt, Order, Piece, Place, PlanFacts, Sentence, Stand, WaitToEnd,
};
use rules::project_file::Visibility;
use rules::session::Agent;
use rules::words::fill;
use rules::{ClosedList, Millis};

use crate::app::{AppModel, WorkspaceFilter};
use crate::clock::when;
use crate::now::{Group, Row};
use crate::props::{Action, EmptyProps, LookProps, PlanProgressProps, look_of, row_props};
use crate::sessions::UndoLineProps;
use crate::style::{StateStyle, Tone};
use crate::work::PlanWork;

mod change;
mod project;
pub use change::{
    PickFor, PickLineProps, PickPersonProps, PickPlanProps, PickWhoProps, PlanAsk, PlanChanged,
    PlanFile, PlanGesture, PlanGestureProps, PlanMenuLineProps, PlanMenuProps, PlanMoreProps,
    PlanPickerBody, PlanPickerProps, PlanSent,
};
use change::{change_action, one_text};
pub use project::{PlanBoxItemProps, PlanBoxRowProps, PlanOpenedProps, ProjectPlansProps};

/// How the list of plans is grouped.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, HotValue)]
pub enum PlansOrder {
    /// What needs the person first, then what moves, then the rest.
    #[default]
    ByStatus,
    /// Under the tool that wrote each plan.
    ByProvider,
    ByProject,
}

/// One piece of a sentence.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct PieceProps {
    pub text: String,
    /// The name of a plan, a person, or what somebody does: darker than the words around it.
    pub name: bool,
    /// In the colour of a warning; on a selected row in `ink`.
    pub warning: bool,
    /// In the opened plan the name of a plan leads to it, with a thin line under it. On a list a
    /// name is no button: the whole row is one.
    pub open: Option<Action>,
}

/// A sentence in its pieces.
fn pieces(sentence: &Sentence) -> Vec<PieceProps> {
    let pieces = sentence.0.iter().map(|piece| {
        let (text, name, warning) = match piece {
            Piece::Plain(text) => (text, false, false),
            Piece::Name(text) | Piece::Person(text) => (text, true, false),
            Piece::Warning(text) => (text, false, true),
            Piece::WarningName(text) => (text, true, true),
        };
        PieceProps {
            text: text.clone(),
            name,
            warning,
            open: None,
        }
    });
    pieces.collect()
}

fn text_of(pieces: &[PieceProps]) -> String {
    pieces.iter().map(|p| p.text.as_str()).collect()
}

/// Where a plan stands, in words, where no title of a group says it.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct PlanStateProps {
    /// "Waits", "In progress", "Untracked".
    pub words: String,
    pub tone: Tone,
    /// "No checklist", in a project without an order.
    pub note: Option<String>,
}

/// The one button of a plan, or of one line in the box of an opened plan.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct PlanButtonProps {
    /// The filled one. The others are quiet, since a list can hold many.
    pub primary: bool,
    pub label: String,
    /// The closed word of the tool it starts: the icon.
    pub agent: Option<String>,
    /// What a screen reader reads; it begins with `label`.
    pub spoken: String,
    pub action: Action,
    /// `false`: a change of an order waits for its answer, or the core is away.
    pub enabled: bool,
}

/// One line under a plan.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct PlanUnderProps {
    /// The bent arrow stands before it.
    pub arrow: bool,
    pub words: Vec<PieceProps>,
}

/// One plan in the list.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct PlanRowProps {
    pub project_id: String,
    pub file: String,
    /// Without the project's name at its front.
    pub title: String,
    pub project: String,
    pub path: String,
    /// "Only you" for a plan under `personal/` in a team with others in it, else empty.
    pub visibility: String,
    /// Under `personal/`: the lock, where every row has a sign for who can read it.
    pub private: bool,
    /// The closed word of the tool that wrote it: the picture. `None`: written by hand.
    pub agent: Option<String>,
    /// The tools it was handed over to, in order. Only beside a sentence that is not about order.
    pub handed_to: Vec<String>,
    /// The second line: what it waits for, or its tool and the step it is at. In a project's tab
    /// the bar stands in the place of the latter, and this is empty.
    pub sentence: Vec<PieceProps>,
    /// The sentence is about order: it wraps and is never cut. The other one is cut.
    pub wraps: bool,
    /// What a narrow list says in the place of `sentence`, since it draws no bar: "2 of 6 done ·
    /// Now: Take the card". `None`: the same.
    pub narrow: Option<String>,
    /// The lines under it. They belong to the row, also for the focus and for what it reads.
    pub under: Vec<PlanUnderProps>,
    pub progress: Option<PlanProgressProps>,
    /// Where it stands, in a project's tab that is not in groups.
    pub state: Option<PlanStateProps>,
    /// The state of the session that works on it or on a part of it: the tag, and the dot on the
    /// picture.
    pub session_style: Option<StateStyle>,
    /// "@Ana" or "Cloud", for a session that isn't the person's own on this machine.
    pub provenance: Option<String>,
    /// "11:57" today, else the date and the time.
    pub when: String,
    /// `None`: the arrow.
    pub button: Option<PlanButtonProps>,
    /// "…", in the place of the time while the person points at the row or it has the focus.
    /// `None` in a project's tab, and with a core that knows no order.
    pub more: Option<PlanMoreProps>,
    /// Its menu or picker is open, or its change was not saved.
    pub marked: bool,
    /// What a press on the row does.
    pub open: Action,
    /// What a screen reader reads, with the lines under it.
    pub spoken: String,
}

/// A group of plans.
#[derive(Clone, Debug, Default, PartialEq, HotValue)]
pub struct PlanGroupProps {
    /// Empty: the rows stand without a title.
    pub title: String,
    /// The tool's closed word, for a group of one tool's plans.
    pub agent: Option<String>,
    /// How many, behind the title. `None`: none, and `words` say so.
    pub count: Option<usize>,
    /// The words behind the number.
    pub words: Vec<PieceProps>,
    /// "Can start, 3 plans. None waits for another."
    pub spoken: String,
    pub rows: Vec<PlanRowProps>,
}

/// The line above a list of plans.
#[derive(Clone, Debug, Default, PartialEq, HotValue)]
pub struct PlansHeaderProps {
    /// "36 plans · 4 need you · 7 in progress", then the same with less. The first one that fits
    /// is drawn. One alone is cut where there is no room.
    pub sentences: Vec<String>,
    pub can_start: Option<CanStartProps>,
}

/// The button of the header that leads to the first plan that can start. It is never left out.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct CanStartProps {
    /// "5 can start", before a small arrow down.
    pub label: String,
    /// "5 can start. Go to them."
    pub spoken: String,
    /// The file of that plan: its row gets the focus.
    pub file: String,
}

/// The Plans screen.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct PlansProps {
    pub search: String,
    pub look: LookProps,
    pub order: PlansOrder,
    pub header: PlansHeaderProps,
    pub groups: Vec<PlanGroupProps>,
    /// The file of the row that Tab leads to: the list is one stop, and the arrow keys go from
    /// plan to plan.
    pub stop: Option<String>,
    /// The menu or the picker of one of the plans.
    pub gesture: Option<PlanGestureProps>,
    /// What the last change did, at the bottom.
    pub undo: Option<UndoLineProps>,
    pub empty: Option<EmptyProps>,
    pub read_only: bool,
    pub has_projects: bool,
}

fn progress(s: &PlanSummary) -> Option<PlanProgressProps> {
    let total = s.done + s.in_progress + s.pending;
    (total > 0).then(|| PlanProgressProps {
        done: s.done,
        total,
        left: s.in_progress + s.pending,
        in_progress: s.in_progress,
        current_step: s.current_step.clone(),
    })
}

/// The tools of a plan, in order. Once its work moved from one session to another, the core
/// says each turn: the first one made the plan, the last one has it now, and a tool the person
/// went back to is named again. Else, the tools that wrote or carried its file.
fn tools_of(p: &LocalPlanView) -> Vec<&api::OpenWord<Agent>> {
    let mut tools: Vec<&api::OpenWord<Agent>> = if p.turns.is_empty() {
        p.agents.iter().collect()
    } else {
        p.turns.iter().map(|t| &t.agent).collect()
    };
    tools.dedup();
    tools
}

/// Whether the plan went through more than one tool: then its line of tools is worth saying.
pub(crate) fn changed_tools(p: &LocalPlanView) -> bool {
    tools_of(p).len() > 1
}

const BY_HAND: &str = "Written by hand";

/// "Claude Code", "Claude Code, then Antigravity"; empty when no session wrote it.
fn tools_line(p: &LocalPlanView) -> String {
    let names: Vec<String> = tools_of(p).into_iter().map(label).collect();
    names.join(", then ")
}

/// The same; "Written by hand" when no session wrote it.
pub(crate) fn by_line(p: &LocalPlanView) -> String {
    let tools = tools_line(p);
    if tools.is_empty() {
        BY_HAND.to_owned()
    } else {
        tools
    }
}

/// A word as `rules` says it, or as the core sent it when this version doesn't know it.
fn label<T: ClosedList>(w: &api::OpenWord<T>) -> String {
    w.known()
        .map_or_else(|| w.as_str().to_owned(), |k| k.label().to_owned())
}

fn is_private(p: &LocalPlanView) -> bool {
    p.visibility.known() == Some(Visibility::Personal)
}

/// Parts read one after the other, each a sentence of its own.
fn read_aloud(parts: impl IntoIterator<Item = String>) -> String {
    let mut out = String::new();
    for part in parts.into_iter().filter(|p| !p.is_empty()) {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&part);
        if !part.ends_with(['.', '!', '?', '…']) {
            out.push('.');
        }
    }
    out
}

/// A list of plans and how they stand to each other.
struct PlanList<'a> {
    /// The newest first.
    plans: Vec<&'a LocalPlanView>,
    /// What the lines of each say.
    lines: Vec<PlanLines>,
    order: Order,
    stands: Vec<Stand>,
    /// Every session of every board, and the place there of the one on each plan.
    sessions: Vec<Row>,
    on: Vec<Option<usize>>,
    /// The projects in which an order is written.
    ordered: HashSet<&'a str>,
}

/// Which list a row stands in.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RowOf {
    /// The Plans screen.
    Plans,
    /// The tab of the opened project: no buttons, and the bar instead of the step it is at.
    Tab,
}

fn facts<'a>(plans: &'a [&LocalPlanView], lines: &'a [PlanLines]) -> Vec<PlanFacts<'a>> {
    let facts = plans.iter().zip(lines).map(|(p, lines)| PlanFacts {
        project: p.project.id.as_str(),
        project_name: &p.project.name,
        folder: p.order.as_ref().map_or("", |o| &o.folder),
        path: &p.path,
        title: &p.title,
        done: p.summary.done,
        doing: p.summary.in_progress,
        left: p.summary.pending,
        lines,
    });
    facts.collect()
}

impl PlanList<'_> {
    /// The session that works on a plan, or did last, while a board shows it.
    fn session(&self, plan: usize) -> Option<&Row> {
        self.on[plan].map(|at| &self.sessions[at])
    }

    fn facts(&self) -> Vec<PlanFacts<'_>> {
        facts(&self.plans, &self.lines)
    }

    /// The row of a plan among these: its own, or that of the plan it is a part of.
    fn row_of<'a>(&self, groups: &'a [PlanGroupProps], plan: &ProjectFileId) -> Option<&'a String> {
        let row = |file: &ProjectFileId| {
            let mut rows = groups.iter().flat_map(|g| &g.rows);
            Some(&rows.find(|r| r.file == file.as_str())?.file)
        };
        row(plan).or_else(|| {
            let plan = self.plans.iter().position(|p| &p.file == plan)?;
            row(&self.plans[self.order.placed[plan].whole?].file)
        })
    }

    fn at_path(&self, path: &str) -> Option<usize> {
        self.plans.iter().position(|p| p.path == path)
    }

    /// Whether an order is written in the project of a plan.
    fn is_ordered(&self, plan: usize) -> bool {
        self.ordered.contains(self.plans[plan].project.id.as_str())
    }

    /// Whether the agent that starts on a plan now must be told that it is not free.
    fn waits(&self, plan: usize) -> bool {
        !self.order.placed[plan].waits.is_empty() || self.stands[plan].place == Place::Waits
    }
}

impl AppModel {
    /// The plans of the workspace picked in the sidebar, as the core listed them.
    fn filtered_plans(&self) -> Vec<&LocalPlanView> {
        let Some(list) = self.plans.data() else {
            return Vec::new();
        };
        let views = self.files.views();
        list.plans
            .iter()
            .filter(|p| {
                let Some(v) = views.iter().find(|v| v.project.id == p.project.id) else {
                    // A project the list of projects doesn't name yet: shown with everything.
                    return self.workspace_filter == WorkspaceFilter::All;
                };
                match &self.workspace_filter {
                    WorkspaceFilter::All => true,
                    WorkspaceFilter::Team(t) => v.team.as_ref() == Some(t),
                    WorkspaceFilter::LocalOnly => {
                        v.home.known() == Some(rules::repository::Home::Machine)
                    }
                }
            })
            .collect()
    }

    /// How these plans stand to each other, with the sessions of every board. `with`: one of
    /// them, with these lines instead of its own.
    fn plan_list<'a>(
        &self,
        mut plans: Vec<&'a LocalPlanView>,
        with: Option<(&ProjectFileId, &[String])>,
    ) -> PlanList<'a> {
        plans.sort_by_key(|p| Reverse(p.changed_at));
        let lines = plans.iter().map(|p| {
            let own = p.order.as_ref().map_or(&[][..], |o| &o.lines);
            let with = with.filter(|(file, _)| *file == &p.file);
            rules::plan_lines::read(with.map_or(own, |(_, lines)| lines))
        });
        let lines: Vec<PlanLines> = lines.collect();
        let order = plan_order::plan_order(&facts(&plans, &lines), self.my_name());
        let sessions = self.rows();
        let on: Vec<Option<usize>> = plans
            .iter()
            .map(|p| {
                let session = p.session.as_ref()?;
                sessions.iter().position(|r| &r.session == session)
            })
            .collect();
        let stands = order.stands(|plan| {
            let r = &sessions[on[plan]?];
            Some(OnIt {
                group: r.group.screen()?,
                who: r.person.as_ref().map(|name| format!("@{name}")),
            })
        });
        let mut ordered: HashSet<&str> = plans.iter().map(|p| p.project.id.as_str()).collect();
        ordered.retain(|project| order.written(project));
        PlanList {
            plans,
            lines,
            order,
            stands,
            sessions,
            on,
            ordered,
        }
    }

    /// The button of a plan, with what only the app knows: which tool it would start, and whether
    /// a stopped session can be continued from here.
    fn plan_button(
        &self,
        list: &PlanList,
        plan: usize,
        button: &Button,
    ) -> Option<PlanButtonProps> {
        let own = list.session(plan);
        let name = list.order.name(plan);
        let label = match button {
            Button::ContinueNow => {
                let r = own?;
                let session = row_props(r, self.now, self);
                if !session.can_continue {
                    return None;
                }
                let id = r.session.0.clone();
                let tool = session.suggested_target;
                return Some(PlanButtonProps {
                    primary: true,
                    label: plan_order::CONTINUE.to_owned(),
                    spoken: format!("{} {name}", plan_order::CONTINUE),
                    action: if session.direct_continue && tool.is_some() {
                        Action::QuickContinue {
                            session: id,
                            tool: tool.clone(),
                        }
                    } else {
                        Action::OpenWorkHandover(id)
                    },
                    agent: tool,
                    enabled: true,
                });
            }
            Button::DidIt(wait) => return Some(self.did_it(list.plans[plan], wait)),
            Button::DoThisFirst(wait) => return Some(self.do_this_first(list, plan, wait)),
            Button::Continue => plan_order::CONTINUE,
            Button::Start => plan_order::START,
            Button::None => return None,
        };
        // Its work went on elsewhere, or its session is in a state this version doesn't know.
        if own.is_some_and(|r| r.continued.is_some() || r.group == Group::Other) {
            return None;
        }
        let agent = self.default_plan_provider();
        let mut spoken = match button {
            Button::Continue => fill(
                plan_order::CONTINUE_SPOKEN,
                &[("name", &name), ("tool", agent.label())],
            ),
            _ => format!("{label} {name} with {}", agent.label()),
        };
        if let Some(picked) = self.launch_words(agent) {
            spoken.push_str(&format!(" ({picked})"));
        }
        let p = list.plans[plan];
        Some(PlanButtonProps {
            primary: false,
            label: label.to_owned(),
            agent: Some(agent.as_str().to_owned()),
            spoken,
            action: self.start_action(p),
            enabled: true,
        })
    }

    /// An agent begins or goes on with a plan, in the tool the person starts plans with.
    fn start_action(&self, p: &LocalPlanView) -> Action {
        Action::StartPlanWithProvider {
            project: p.project.id.as_str().to_owned(),
            file_path: p.path.clone(),
            provider: self.default_plan_provider().as_str().to_owned(),
        }
    }

    /// "I did it": ends the wait for something the reader does.
    fn did_it(&self, p: &LocalPlanView, wait: &WaitToEnd) -> PlanButtonProps {
        PlanButtonProps {
            primary: false,
            label: plan_order::I_DID_IT.to_owned(),
            agent: None,
            spoken: fill(plan_order::I_DID_IT_SPOKEN, &[("what", &wait.name)]),
            action: change_action(p, PlanAsk::DidIt(one_text(wait))),
            enabled: self.can_change_plans(),
        }
    }

    /// "Do this first": a plan in a circle no longer waits for the one its sentence names.
    fn do_this_first(&self, list: &PlanList, plan: usize, wait: &WaitToEnd) -> PlanButtonProps {
        let name = list.order.name(plan);
        let values = [("name", name.as_str()), ("other", &wait.name)];
        PlanButtonProps {
            primary: false,
            label: plan_order::DO_THIS_FIRST.to_owned(),
            agent: None,
            spoken: fill(plan_order::DO_THIS_FIRST_SPOKEN, &values),
            action: change_action(list.plans[plan], PlanAsk::NoWait(one_text(wait))),
            enabled: self.can_change_plans(),
        }
    }

    /// One plan of a list as its row shows it.
    fn plan_row(&self, list: &PlanList, plan: usize, of: RowOf, now: Millis) -> PlanRowProps {
        let (p, stand) = (list.plans[plan], &list.stands[plan]);
        let row = plan_order::row(&list.order, &list.stands, plan, list.can_change(plan));
        let own = list.session(plan);
        // The tag of an ended session says nothing here, and nothing works on a finished plan.
        let tagged = row.tag.map_or(own, |plan| list.session(plan));
        let session_style = tagged
            .filter(|r| r.group != Group::Ended && stand.place != Place::Done)
            .map(|r| r.style.clone());
        let provenance = tagged.and_then(|r| self.provenance(r));

        let progress = progress(&p.summary);
        // Nothing goes on in a plan that nobody has begun, though the core names its first step.
        let step = (p.summary.current_step.as_ref()).filter(|_| stand.begun);
        let bar_says_it = of == RowOf::Tab && row.sentence.is_none() && row.marked.is_none();
        let at = row.marked.or_else(|| step.map(|s| format!("Now: {s}")));
        let tools = tools_line(p);
        let said = |first: String| -> Vec<String> {
            let parts = [first, at.clone().unwrap_or_default()];
            parts.into_iter().filter(|p| !p.is_empty()).collect()
        };
        let wraps = row.sentence.is_some();
        let (mut sentence, spoken_sentence, narrow) = match &row.sentence {
            Some(sentence) => (pieces(sentence), vec![sentence.text()], None),
            None => {
                let mut parts = said(tools);
                if parts.is_empty() {
                    parts.push(BY_HAND.to_owned());
                }
                let narrow = progress.as_ref().filter(|_| stand.begun).map(|g| {
                    let (done, total) = (g.done.to_string(), g.total.to_string());
                    let far = fill(
                        plan_order::STEPS_DONE,
                        &[("done", &done), ("total", &total)],
                    );
                    said(far).join(" · ")
                });
                let all = Sentence::from(Piece::Plain(parts.join(" · ")));
                (pieces(&all), parts, narrow)
            }
        };
        if bar_says_it {
            sentence.clear();
        }
        let under: Vec<PlanUnderProps> = row
            .under
            .iter()
            .map(|u| PlanUnderProps {
                arrow: u.arrow,
                words: pieces(&u.words),
            })
            .collect();

        let private = is_private(p);
        let team = self
            .files
            .project(&p.project.id)
            .and_then(|v| v.team.clone());
        let visibility = if private && self.has_others(team) {
            label(&p.visibility)
        } else {
            String::new()
        };
        let title = list.order.title(plan).to_owned();
        let steps = progress
            .as_ref()
            .map(|g| format!("{} of {} steps done", g.done, g.total));
        let spoken = read_aloud(
            [stand.place.label().to_owned(), title.clone()]
                .into_iter()
                .chain(session_style.as_ref().map(|s| s.word.clone()))
                .chain(provenance.clone())
                .chain(steps)
                .chain(spoken_sentence)
                .chain(under.iter().map(|u| text_of(&u.words)))
                .chain([format!("Project {}", p.project.name), visibility.clone()]),
        );

        let mut agents = tools_of(p).into_iter().map(|a| a.as_str().to_owned());
        let agent = agents.next();
        let mut handed_to: Vec<String> = Vec::new();
        for a in agents.filter(|_| !wraps && !bar_says_it) {
            if Some(&a) != agent.as_ref() && !handed_to.contains(&a) {
                handed_to.push(a);
            }
        }
        let (project_id, file) = (p.project.id.as_str().to_owned(), p.file.as_str().to_owned());
        // Where an order is written, the plan among the others says more than its session.
        let session = own.filter(|_| !list.is_ordered(plan));
        let open = match (of, session) {
            (RowOf::Tab, _) => Action::OpenFileHistory(project_id.clone(), file.clone()),
            (RowOf::Plans, Some(r)) => Action::OpenWork(r.session.0.clone()),
            (RowOf::Plans, None) => Action::OpenPlanFile(project_id.clone(), file.clone()),
        };
        let (button, more) = match of {
            RowOf::Plans => (
                self.plan_button(list, plan, &row.button),
                self.plan_more(list, plan),
            ),
            RowOf::Tab => (None, None),
        };
        PlanRowProps {
            project_id,
            file,
            title,
            project: p.project.name.clone(),
            path: p.path.clone(),
            visibility,
            private,
            agent,
            handed_to,
            sentence,
            wraps,
            narrow,
            under,
            progress,
            state: None,
            session_style,
            provenance,
            when: when(p.changed_at.into(), now, self.offset),
            button,
            more,
            marked: self.is_marked_plan(&p.file),
            open,
            spoken,
        }
    }

    /// The groups of a list by where the plans stand. `found`: the plans a search found.
    fn plan_groups(
        &self,
        list: &PlanList,
        found: Option<&[usize]>,
        of: RowOf,
        now: Millis,
    ) -> Vec<PlanGroupProps> {
        plan_order::groups(&list.order, &list.stands, found)
            .into_iter()
            .map(|g| PlanGroupProps {
                title: g.place.label().to_owned(),
                agent: None,
                count: (!g.rows.is_empty()).then_some(g.rows.len()),
                words: pieces(&g.words),
                spoken: g.spoken(),
                rows: g
                    .rows
                    .iter()
                    .map(|p| self.plan_row(list, *p, of, now))
                    .collect(),
            })
            .collect()
    }

    /// The row that Tab leads to: that of the plan the keys were at last, or of the plan it is a
    /// part of; else the first one.
    fn plan_stop(&self, list: &PlanList, groups: &[PlanGroupProps]) -> Option<String> {
        let at = self.plan_at.as_ref().and_then(|at| list.row_of(groups, at));
        at.or_else(|| Some(&groups.iter().flat_map(|g| &g.rows).next()?.file))
            .cloned()
    }

    /// The groups by tool or by project: every plan has a row.
    fn plan_groups_by(
        &self,
        list: &PlanList,
        found: Option<&[usize]>,
        tool: bool,
        now: Millis,
    ) -> Vec<PlanGroupProps> {
        let mut rows: Vec<usize> = match found {
            Some(found) => found.to_vec(),
            None => (0..list.plans.len()).collect(),
        };
        // The tools in the order `rules` lists them; plans that no session wrote last.
        let key = |plan: &usize| {
            let p = list.plans[*plan];
            if !tool {
                return (0, p.project.name.to_lowercase());
            }
            match tools_of(p).first() {
                Some(w) => {
                    let known = w
                        .known()
                        .and_then(|a| Agent::ALL.iter().position(|x| *x == a));
                    (known.unwrap_or(Agent::ALL.len()), w.as_str().to_owned())
                }
                None => (usize::MAX, String::new()),
            }
        };
        rows.sort_by_cached_key(key);
        let mut groups: Vec<PlanGroupProps> = Vec::new();
        for plan in rows {
            let p = list.plans[plan];
            let (title, agent) = match tools_of(p).first() {
                _ if !tool => (p.project.name.clone(), None),
                Some(w) => (label(w), Some(w.as_str().to_owned())),
                None => (BY_HAND.to_owned(), None),
            };
            if groups.last().is_none_or(|g| g.title != title) {
                groups.push(PlanGroupProps {
                    title,
                    agent,
                    count: None,
                    words: Vec::new(),
                    spoken: String::new(),
                    rows: Vec::new(),
                });
            }
            if let Some(g) = groups.last_mut() {
                g.rows.push(self.plan_row(list, plan, RowOf::Plans, now));
            }
        }
        for g in &mut groups {
            let n = g.rows.len();
            let plans = match n {
                1 => plan_order::PLANS_ONE.to_owned(),
                _ => fill(plan_order::PLANS_MANY, &[("n", &n.to_string())]),
            };
            g.count = Some(n);
            g.spoken = fill(
                plan_order::HEADING_SPOKEN,
                &[("group", &g.title), ("plans", &plans)],
            );
        }
        groups
    }

    /// The Plans screen: the plans of the picked workspace, grouped as the person chose.
    pub fn plans_props(&self, now: Millis) -> PlansProps {
        let scoped = self.filtered_plans();
        let has_plans = !scoped.is_empty();
        let list = self.plan_list(scoped, None);
        let query = self.plans_search.to_lowercase();
        let found: Option<Vec<usize>> = (!query.trim().is_empty()).then(|| {
            let matches = |p: &LocalPlanView| {
                crate::props::matches_list(&query, [&p.title, &p.project.name, &p.path])
            };
            let plans = list.plans.iter().enumerate();
            plans.filter(|(_, p)| matches(p)).map(|(i, _)| i).collect()
        });
        let found = found.as_deref();
        let groups = match self.plans_order {
            PlansOrder::ByStatus => self.plan_groups(&list, found, RowOf::Plans, now),
            PlansOrder::ByProvider => self.plan_groups_by(&list, found, true, now),
            PlansOrder::ByProject => self.plan_groups_by(&list, found, false, now),
        };
        let groups = self.held_groups(groups, |file| {
            let plan = list.plans.iter().position(|p| p.file.as_str() == file)?;
            Some(self.plan_row(&list, plan, RowOf::Plans, now))
        });

        let look = look_of(&self.plans, now, self.offset);
        let has_projects = self.files.views_in(&self.workspace_filter).next().is_some();
        let empty = (!has_plans && !look.loading).then(|| EmptyProps {
            title: if has_projects { "Create your first plan" } else { "Start with a project" }.into(),
            text: if has_projects {
                "Outline the steps yourself or let a provider help. Plans saved from your sessions also appear here.".into()
            } else {
                "Create a project in this workspace to keep your plans and track progress across sessions.".into()
            },
            button: self.connection.may_write().then(|| if has_projects { "+ New plan" } else { "+ New project" }.into()),
        });
        PlansProps {
            search: self.plans_search.clone(),
            look,
            order: self.plans_order,
            header: plans_header(&list, found, &groups),
            stop: self.plan_stop(&list, &groups),
            groups,
            gesture: self.plan_gesture_props(),
            undo: self.undo_line_props(now),
            empty,
            read_only: !self.connection.may_write(),
            has_projects,
        }
    }

    /// Whether an agent that starts on this plan now must be told that it waits. `path`: from the
    /// project's top.
    pub(crate) fn plan_waits(&self, project: &api::ProjectId, path: &str) -> bool {
        let list = self.project_list(project, None);
        list.at_path(path).is_some_and(|plan| list.waits(plan))
    }

    /// Where the work of a saved plan stands, for the agent that starts on it.
    pub(crate) fn plan_work(&self, project: &api::ProjectId, path: &str) -> PlanWork {
        let list = self.project_list(project, None);
        let is_whole = list.at_path(path).is_some_and(|plan| {
            progress(&list.plans[plan].summary).is_none()
                && !list.order.placed[plan].parts.is_empty()
        });
        match is_whole {
            true => PlanWork::Parts,
            false => PlanWork::Steps,
        }
    }
}

/// The line above a list. `groups`: as they are drawn, for the row that its button leads to.
fn plans_header(
    list: &PlanList,
    found: Option<&[usize]>,
    groups: &[PlanGroupProps],
) -> PlansHeaderProps {
    let h = plan_order::header(&list.order, &list.stands, found);
    let line = |parts: [Option<&String>; 3]| {
        let parts: Vec<&str> = parts.into_iter().flatten().map(String::as_str).collect();
        parts.join(" · ")
    };
    let (needs, moving) = (h.needs_you.as_ref(), h.in_progress.as_ref());
    let mut sentences = vec![line([Some(&h.plans), needs, moving])];
    // With an order nothing is cut: what has no room is left out whole.
    if !list.ordered.is_empty() {
        sentences.extend([line([None, needs, moving]), line([None, needs, None])]);
        sentences.push(String::new());
        sentences.dedup();
    }
    let free: HashSet<&str> = (list.plans.iter().zip(&list.stands))
        .filter(|(_, stand)| stand.place == Place::CanStart)
        .map(|(p, _)| p.file.as_str())
        .collect();
    let mut rows = groups.iter().flat_map(|g| &g.rows);
    let first = rows.find(|r| free.contains(r.file.as_str()));
    let places = plan_order::groups(&list.order, &list.stands, found);
    let n = places.iter().find(|g| g.place == Place::CanStart);
    let n = n.map_or(0, |g| g.rows.len()).to_string();
    PlansHeaderProps {
        sentences,
        can_start: h.can_start.zip(first).map(|(label, first)| CanStartProps {
            spoken: fill(plan_order::COUNT_CAN_START_SPOKEN, &[("n", &n)]),
            label,
            file: first.file.clone(),
        }),
    }
}
