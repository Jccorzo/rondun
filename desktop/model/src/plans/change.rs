//! A change of the order between plans that a person makes here: the menu of a plan, the picker of
//! another plan or of what somebody does, the change on its way, and what is told after it.
//!
//! Two states. What is open is one [`PlanGesture`]; it closes when the person looks at something
//! else. The change on its way is one [`Act`]: while it is busy no other change is sent, and an
//! answer to an older one is dropped. The two don't wait for each other: the answer is told
//! whatever is open.
//!
//! What a person may choose, why not, and every sentence come from [`rules::plan_order`]. The
//! core asks the same rules again before it writes the file.

use super::*;
use crate::app::{Out, Screen, Section, Target};
use crate::clock::{hh_mm, iso_date};
use crate::files::{Act, ActMove, FileOrder, Outcome, ProjectTab};
use crate::load::{Failure, Load};
use crate::undo::{Done, Told, UndoEvent};
use api::local::{LocalPlanOrderAnswer, LocalPlanOrderChange};
use api::project::LocalFileRestore;
use api::requests::MembersAnswer;
use api::{PersonRef, ProjectFileId, ProjectId, Word};
use rules::Code;
use rules::plan_lines::{LineChange, Wait, Waited};
use rules::plan_order::{Asked, MenuLine, On, PlanChange, WhyNot};

/// The file of a plan, in its project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanFile {
    pub project: ProjectId,
    pub file: ProjectFileId,
}

impl PlanFile {
    pub fn new(project: String, file: String) -> PlanFile {
        PlanFile {
            project: ProjectId::new(project),
            file: ProjectFileId::new(file),
        }
    }
}

/// One change of a plan's lines, as a button or a line of the menu asks for it. Another plan is
/// named by its file; a wait that goes by one of its texts in the file, as it was drawn.
#[derive(Clone, Debug, PartialEq, Eq, HotValue)]
pub enum PlanAsk {
    WaitForPlan(String),
    /// Something the reader does. `who`: their name as it goes into the file, `@Ana`; `None` in a
    /// plan that only they see.
    WaitForYou {
        who: Option<String>,
        what: String,
    },
    /// Something another person of the team does.
    WaitForPerson {
        who: String,
        what: String,
    },
    NoWait(String),
    DidIt(String),
    PartOf(String),
    NotPartOf,
    Done,
    NotDone,
}

/// What a picker asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, HotValue)]
pub enum PickFor {
    /// "What must be done first?"
    Wait,
    /// "Which plan does it belong to?"
    Whole,
}

impl PickFor {
    fn ask(self, file: &ProjectFileId) -> PlanAsk {
        match self {
            PickFor::Wait => PlanAsk::WaitForPlan(file.0.clone()),
            PickFor::Whole => PlanAsk::PartOf(file.0.clone()),
        }
    }
}

/// The menu or the picker of one plan, while it is open.
#[derive(Clone, Debug, PartialEq)]
pub struct PlanGesture {
    plan: PlanFile,
    /// Where it was opened. Anywhere else it is closed.
    place: PlanPlace,
    /// The rows as they stood when it was opened, by the titles of their groups: no row moves
    /// under a menu.
    held: Vec<(String, Vec<String>)>,
    open: Open,
}

/// The list or the opened plan that a gesture belongs to.
#[derive(Clone, Debug, PartialEq)]
enum PlanPlace {
    List {
        order: PlansOrder,
        search: String,
        workspace: WorkspaceFilter,
    },
    Opened {
        plan: PlanFile,
        /// The whole window shows it.
        full: bool,
        tab: ProjectTab,
        sort: Option<FileOrder>,
    },
}

#[derive(Clone, Debug, PartialEq)]
enum Open {
    /// The menu, with the line the keys are at.
    Menu(MenuLine),
    Picker(Picker),
}

#[derive(Clone, Debug, PartialEq)]
struct Picker {
    pick: PickFor,
    search: String,
    at: PickAt,
    /// The other plans of the project, each with why it can't be chosen. To ask that takes a
    /// while in a large project, so it is asked when the picker opens and when the plans change,
    /// not when it is drawn. No line moves until the search changes.
    plans: Vec<(ProjectFileId, Option<WhyNot>)>,
    /// The people of the project's team, asked for when a picker for a wait opens. Idle where the
    /// person has nobody else in it.
    people: Load<Vec<PersonRef>>,
    /// "Something a person does…" was chosen.
    person: Option<PersonForm>,
}

/// The line of a picker that the keys are at.
#[derive(Clone, Debug, PartialEq)]
enum PickAt {
    Nothing,
    Plan(ProjectFileId),
    /// "Something a person does…"
    Person,
    /// The plan that was chosen is not there any more. Nothing takes its place by itself.
    Gone,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct PersonForm {
    /// `None`: the reader.
    who: Option<PersonRef>,
    what: String,
}

/// A change that was sent, with what is told after it.
#[derive(Clone, Debug, PartialEq)]
pub struct PlanSent {
    plan: PlanFile,
    /// The lines of the plan when it was sent.
    was: Vec<String>,
    asked: Asked,
    what: SentWhat,
}

/// A change that was saved, with what Undo needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanChanged {
    plan: PlanFile,
    asked: Asked,
    /// Its lines before and after.
    was: Vec<String>,
    became: Vec<String>,
    /// What the core gave to put the file back as it was.
    restore: LocalFileRestore,
}

#[derive(Clone, Debug, PartialEq)]
enum SentWhat {
    Change(PlanAsk),
    /// Undo: the file goes back to a content with these lines.
    Back(Vec<String>),
}

/// "…" on a plan.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct PlanMoreProps {
    pub spoken: String,
    pub action: Action,
}

/// What is open over the list or at the opened plan. The keys Up and Down send
/// [`Action::StepPlanGesture`]; Escape is [`Action::DismissOverlay`].
#[derive(Clone, Debug, PartialEq, HotValue)]
pub enum PlanGestureProps {
    Menu(PlanMenuProps),
    Picker(Box<PlanPickerProps>),
}

#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct PlanMenuProps {
    /// The plan it belongs to.
    pub file: String,
    pub spoken: String,
    pub lines: Vec<PlanMenuLineProps>,
    /// What Return does now.
    pub on_return: Option<Action>,
}

#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct PlanMenuLineProps {
    pub words: String,
    /// It begins a new block: a thin line above it.
    pub begins: bool,
    /// The keys are at it.
    pub at: bool,
    /// While a change is on its way, or the core is away, nothing can be changed.
    pub enabled: bool,
    pub action: Action,
}

#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct PlanPickerProps {
    /// The plan it belongs to.
    pub file: String,
    pub title: String,
    /// "Send a mail when the order is ready waits for…"
    pub about: Vec<PieceProps>,
    /// Both, as a screen reader reads them when it opens.
    pub spoken: String,
    pub body: PlanPickerBody,
    /// What Return does now.
    pub on_return: Option<Action>,
}

#[derive(Clone, Debug, PartialEq, HotValue)]
pub enum PlanPickerBody {
    Plans(PickPlanProps),
    Person(PickPersonProps),
}

#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct PickPlanProps {
    pub search: String,
    /// The words in the empty field.
    pub search_hint: String,
    /// Those that can't be chosen come last.
    pub lines: Vec<PickLineProps>,
    /// Said under the field: nothing was found, or what was chosen is gone.
    pub message: Option<String>,
    /// "Something a person does…", under a thin line.
    pub person: Option<PickLineProps>,
}

#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct PickLineProps {
    /// Its plan; `None` for something a person does.
    pub file: Option<String>,
    /// The tool whose sign it shows.
    pub agent: Option<String>,
    pub name: String,
    /// Where the plan stands, or why it can't be chosen.
    pub under: String,
    /// The keys are at it.
    pub at: bool,
    /// `false`: it is grey, and `under` says why.
    pub can: bool,
    /// `None` for a grey line, and while another change is on its way.
    pub action: Option<Action>,
    pub spoken: String,
}

#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct PickPersonProps {
    pub who_label: String,
    pub who: Vec<PickWhoProps>,
    pub what_label: String,
    pub what: String,
    /// Why nothing can be saved here, or why nobody of the team can be chosen.
    pub message: Option<String>,
    pub back: String,
    pub save: String,
    /// `None`: Save is grey.
    pub on_save: Option<Action>,
}

/// One person of the field Who.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct PickWhoProps {
    pub name: String,
    pub chosen: bool,
    pub action: Action,
}

impl PlanList<'_> {
    fn at(&self, file: &ProjectFileId) -> Option<usize> {
        self.plans.iter().position(|p| &p.file == file)
    }

    /// Whether a person can change the lines of a plan here: not when a session saves the plan,
    /// and not with a core that knows no order.
    pub(super) fn can_change(&self, plan: usize) -> bool {
        let order = self.plans[plan].order.as_ref();
        order.is_some_and(|o| !o.saved_by_session)
    }

    /// Whether the lines of a plan say what was asked.
    fn says(&self, plan: usize, ask: &PlanAsk) -> bool {
        let (at, lines) = (&self.order.placed[plan], &self.lines[plan]);
        let is = |p: usize, file: &str| self.plans[p].file.as_str() == file;
        let gone = |written: &str| lines.waits.iter().all(|w| w.written != written);
        match ask {
            PlanAsk::WaitForPlan(file) => {
                let mut on = at.waits.iter().map(|w| &w.on);
                on.any(|on| matches!(on, On::Plan(p) if is(*p, file)))
            }
            PlanAsk::WaitForYou { what, .. } | PlanAsk::WaitForPerson { what, .. } => {
                lines.waits.iter().any(|w| match &w.what {
                    Waited::Owner(it) | Waited::Named { what: it, .. } => it == what,
                    Waited::Path(_) | Waited::Words(_) => false,
                })
            }
            PlanAsk::NoWait(written) | PlanAsk::DidIt(written) => gone(written),
            PlanAsk::PartOf(file) => at.whole.is_some_and(|p| is(p, file)),
            PlanAsk::NotPartOf => at.whole.is_none(),
            PlanAsk::Done => at.by_hand.is_some(),
            PlanAsk::NotDone => at.by_hand.is_none(),
        }
    }

    /// A change as the line after it says it. `None`: the plan it names is not there.
    fn asked(&self, plan: usize, ask: &PlanAsk) -> Option<Asked> {
        let name_of = |file: &str| {
            let p = self.plans.iter().position(|p| p.file.as_str() == file)?;
            Some(self.order.name(p))
        };
        let (change, other) = match ask {
            PlanAsk::WaitForPlan(file) => (PlanChange::WaitFor, name_of(file)?),
            PlanAsk::WaitForYou { what, .. } => (PlanChange::WaitFor, you_do(what)),
            PlanAsk::WaitForPerson { who, what } => (PlanChange::WaitFor, they_do(who, what)),
            PlanAsk::NoWait(written) => {
                let (name, on) = self.wait(plan, written)?;
                let other = match on {
                    Some(On::You(what)) => you_do(what),
                    Some(On::Person { who, what }) => they_do(who, what),
                    _ => name,
                };
                (PlanChange::NoWait, other)
            }
            PlanAsk::DidIt(written) => (PlanChange::DidIt, self.wait(plan, written)?.0),
            PlanAsk::PartOf(file) => (PlanChange::PartOf, name_of(file)?),
            PlanAsk::NotPartOf => {
                let whole = self.order.placed[plan].whole?;
                (PlanChange::NotPartOf, self.order.name(whole))
            }
            PlanAsk::Done => (PlanChange::Done, String::new()),
            PlanAsk::NotDone => (PlanChange::NotDone, String::new()),
        };
        Some(Asked {
            change,
            plan: self.order.name(plan),
            other,
        })
    }

    /// The wait with this text: its name, and what it is for if that is still open.
    fn wait(&self, plan: usize, written: &str) -> Option<(String, Option<&On>)> {
        let has = |all: &[String]| all.iter().any(|w| w == written);
        let mut to_end = self.order.waits_to_end(plan).into_iter();
        let name = to_end.find(|w| has(&w.written))?.name;
        let mut open = self.order.placed[plan].waits.iter();
        Some((name, open.find(|w| has(&w.written)).map(|w| &w.on)))
    }

    /// Why a plan can't be chosen for another one, if so.
    fn why_not(
        &self,
        facts: &[PlanFacts],
        me: Option<&str>,
        plan: usize,
        pick: PickFor,
        other: usize,
    ) -> Option<WhyNot> {
        let path = self.plans[other].path.as_str();
        let wait = Waited::Path(path.to_owned());
        let change = match pick {
            PickFor::Wait => LineChange::Wait(&wait),
            PickFor::Whole => LineChange::PartOf(path),
        };
        let lines = self.plans[plan]
            .order
            .as_ref()
            .map_or(&[][..], |o| &o.lines);
        let new = rules::plan_lines::change(&lines.join("\n"), change);
        let new = new.map(|text| rules::plan_lines::read(&rules::plan_lines::lines(&text)));
        let new = new.as_ref().unwrap_or(&self.lines[plan]);
        plan_order::may(facts, me, plan, new, Some(other)).err()
    }
}

/// "you: buy the test laptop"
fn you_do(what: &str) -> String {
    fill(plan_order::YOU_DO, &[("what", what)])
}

/// "@Luis: order two scanners"
fn they_do(who: &str, what: &str) -> String {
    fill(plan_order::BOX_PERSON, &[("who", who), ("what", what)])
}

/// How a line names a person: `@Ana`, or `@Ana-Garcia` where two of the team are called Ana or
/// nobody knows who is in it, without any sign that ends a name in a line. `None`: nothing is left
/// of the name.
fn at_name(name: &str, team: &Load<Vec<PersonRef>>) -> Option<String> {
    let words = |name: &str| -> Vec<String> {
        let words = name.split_whitespace().map(|word| {
            let mut word = word.to_owned();
            word.retain(|c| c.is_alphanumeric() || matches!(c, '-' | '\''));
            word
        });
        words.filter(|w| !w.is_empty()).collect()
    };
    let mine = words(name);
    let first = mine.first()?;
    let is_so_called = |p: &&PersonRef| {
        let first_of = words(&p.name).into_iter().next();
        first_of.is_some_and(|f| f.to_lowercase() == first.to_lowercase())
    };
    let alone = match team {
        Load::Idle => true,
        team => (team.data()).is_some_and(|all| all.iter().filter(is_so_called).count() < 2),
    };
    Some(match alone {
        true => format!("@{first}"),
        false => format!("@{}", mine.join("-")),
    })
}

impl AppModel {
    // ---- What is open ----

    /// Where a menu or a picker can be open now.
    fn plan_place(&self) -> Option<PlanPlace> {
        match self.screen {
            Screen::Section(Section::Plans) => Some(PlanPlace::List {
                order: self.plans_order,
                search: self.plans_search.clone(),
                workspace: self.workspace_filter.clone(),
            }),
            Screen::Section(Section::Files) => {
                let h = self.files.history.as_ref()?;
                let project = self
                    .files
                    .open
                    .as_ref()
                    .filter(|open| **open == h.project)?;
                Some(PlanPlace::Opened {
                    plan: PlanFile {
                        project: project.clone(),
                        file: h.file.clone(),
                    },
                    full: h.full_screen,
                    tab: self.files.tab,
                    sort: self.files.browser.plans,
                })
            }
            _ => None,
        }
    }

    /// The menu or the picker closes once the person looks at something else.
    pub(crate) fn keep_plan_gesture(&mut self) {
        let place = self.plan_place();
        self.plan_gesture = (self.plan_gesture.take()).filter(|g| Some(&g.place) == place.as_ref());
    }

    /// "…" on a plan. Pressed again it closes.
    pub(crate) fn open_plan_menu(&mut self, plan: PlanFile, now: Millis) {
        let open = self.plan_gesture.take();
        if !open.is_some_and(|g| g.plan == plan && matches!(g.open, Open::Menu(_))) {
            self.open_gesture(plan, Open::Menu(MenuLine::Open), now);
        }
    }

    /// "Add a wait…" and "Make it part of…". Not while a change is on its way: what can be chosen
    /// may be different after it.
    pub(crate) fn open_plan_picker(
        &mut self,
        out: &mut Vec<Out>,
        plan: PlanFile,
        pick: PickFor,
        now: Millis,
    ) {
        if !self.can_change_plans() {
            return;
        }
        let team = self
            .files
            .project(&plan.project)
            .and_then(|v| v.team.clone());
        let team = team.filter(|team| pick == PickFor::Wait && self.has_others(Some(team.clone())));
        let mut people = Load::default();
        if let Some(team) = team {
            let id = self.ask(out, Target::PlanPeople, "members", &[team.as_str()], None);
            people = people.request(id, now);
        }
        let picker = Picker {
            pick,
            search: String::new(),
            at: PickAt::Nothing,
            plans: Vec::new(),
            people,
            person: None,
        };
        self.open_gesture(plan, Open::Picker(picker), now);
        self.ask_picks();
        self.search_plan_picker(String::new());
    }

    fn open_gesture(&mut self, plan: PlanFile, open: Open, now: Millis) {
        let there = self.project_list(&plan.project, None).at(&plan.file);
        let Some(place) = self.plan_place().filter(|_| there.is_some()) else {
            return;
        };
        // From its menu to a picker the rows stay as they are.
        let held = match self.plan_gesture.take() {
            Some(g) if g.plan == plan => g.held,
            _ => {
                let groups = match place {
                    PlanPlace::List { .. } => self.plans_props(now).groups,
                    PlanPlace::Opened { .. } => self.project_plans_props(now).groups,
                };
                let files = |g: PlanGroupProps| g.rows.into_iter().map(|r| r.file).collect();
                groups
                    .into_iter()
                    .map(|g| (g.title.clone(), files(g)))
                    .collect()
            }
        };
        self.plan_at = Some(plan.file.clone());
        self.plan_gesture = Some(PlanGesture {
            plan,
            place,
            held,
            open,
        });
    }

    /// The groups as they stood when the menu or the picker was opened, with the rows as they are
    /// now. A plan that came since has its row once it is closed.
    pub(super) fn held_groups(
        &self,
        groups: Vec<PlanGroupProps>,
        row: impl Fn(&str) -> Option<PlanRowProps>,
    ) -> Vec<PlanGroupProps> {
        let Some(gesture) = &self.plan_gesture else {
            return groups;
        };
        let mut now = groups;
        let held = gesture.held.iter().map(|(title, files)| {
            let at = now.iter().position(|g| &g.title == title);
            let heading = at.map(|at| now.swap_remove(at));
            let mut heading = heading.unwrap_or_else(|| PlanGroupProps {
                title: title.clone(),
                spoken: title.clone(),
                ..PlanGroupProps::default()
            });
            heading.rows = files.iter().filter_map(|file| row(file)).collect();
            heading
        });
        held.collect()
    }

    /// The plan that a menu or a picker is open for, or that could not be changed.
    pub(super) fn is_marked_plan(&self, file: &ProjectFileId) -> bool {
        let open = self.plan_gesture.as_ref().map(|g| &g.plan);
        let told = self.undo.told().filter(|t| !t.saved).map(|t| &t.plan);
        open.or(told).is_some_and(|p| &p.file == file)
    }

    /// The plans of one project. `with`: one of them, with these lines instead of its own.
    fn project_list(
        &self,
        project: &ProjectId,
        with: Option<(&ProjectFileId, &[String])>,
    ) -> PlanList<'_> {
        let all = self.plans.data().map_or(&[][..], |list| &list.plans);
        let here = all.iter().filter(|p| &p.project.id == project);
        self.plan_list(here.collect(), with)
    }

    fn picker_mut(&mut self) -> Option<&mut Picker> {
        match &mut self.plan_gesture.as_mut()?.open {
            Open::Picker(picker) => Some(picker),
            Open::Menu(_) => None,
        }
    }

    fn picker(&self) -> Option<(&PlanFile, &Picker)> {
        let gesture = self.plan_gesture.as_ref()?;
        match &gesture.open {
            Open::Picker(picker) => Some((&gesture.plan, picker)),
            Open::Menu(_) => None,
        }
    }

    /// Asks of each other plan why it can't be chosen. A plan that came since stands at the end.
    fn ask_picks(&mut self) {
        let Some((plan, picker)) = self.picker() else {
            return;
        };
        let list = self.project_list(&plan.project, None);
        let Some(at) = list.at(&plan.file) else {
            return;
        };
        let all: Vec<usize> = (0..list.plans.len()).filter(|p| *p != at).collect();
        let groups = plan_order::groups(&list.order, &list.stands, Some(&all));
        let facts = list.facts();
        let rows = groups.iter().flat_map(|g| &g.rows).map(|other| {
            let why = list.why_not(&facts, self.my_name(), at, picker.pick, *other);
            (list.plans[*other].file.clone(), why)
        });
        let mut plans: Vec<(ProjectFileId, Option<WhyNot>)> = rows.collect();
        let drawn = |file: &ProjectFileId| picker.plans.iter().position(|(f, _)| f == file);
        plans.sort_by_key(|(file, _)| drawn(file).unwrap_or(usize::MAX));
        if let Some(picker) = self.picker_mut() {
            picker.plans = plans;
        }
    }

    /// The plans a picker shows, each with why it can't be chosen.
    fn pick_lines<'a>(
        &self,
        list: &PlanList,
        picker: &'a Picker,
    ) -> Vec<(usize, &'a Option<WhyNot>)> {
        let query = picker.search.to_lowercase();
        let there = |(file, why): &'a (ProjectFileId, Option<WhyNot>)| Some((list.at(file)?, why));
        let lines = picker.plans.iter().filter_map(there);
        let lines = lines.filter(|(p, _)| {
            let v = list.plans[*p];
            crate::props::matches_list(&query, [&v.title, &v.path])
        });
        lines.collect()
    }

    /// The text in the picker's search. What can't be chosen goes to the end, and the keys to the
    /// first line if it can be chosen.
    pub(crate) fn search_plan_picker(&mut self, text: String) {
        let Some(picker) = self.picker_mut() else {
            return;
        };
        picker.search = text;
        picker.plans.sort_by_key(|(_, why)| why.is_some());
        let Some((plan, picker)) = self.picker() else {
            return;
        };
        let list = self.project_list(&plan.project, None);
        let first = match self.pick_lines(&list, picker).first() {
            Some((p, None)) => PickAt::Plan(list.plans[*p].file.clone()),
            _ => PickAt::Nothing,
        };
        if let Some(picker) = self.picker_mut() {
            picker.at = first;
        }
    }

    /// Up and Down in the menu or the picker. They stop at the ends.
    pub(crate) fn step_plan_gesture(&mut self, down: bool) {
        fn step<T: PartialEq>(mut all: Vec<T>, at: &T, down: bool) -> Option<T> {
            let to = match (all.iter().position(|x| x == at), down) {
                (Some(at), true) => (at + 1).min(all.len() - 1),
                (Some(at), false) => at.saturating_sub(1),
                (None, true) => 0,
                (None, false) => all.len().checked_sub(1)?,
            };
            (to < all.len()).then(|| all.swap_remove(to))
        }
        let Some(gesture) = &self.plan_gesture else {
            return;
        };
        let list = self.project_list(&gesture.plan.project, None);
        let Some(plan) = list.at(&gesture.plan.file) else {
            return;
        };
        let mut open = gesture.open.clone();
        match &mut open {
            Open::Menu(at) => {
                let lines = self.plan_menu(&list, plan).into_iter().flatten().collect();
                if let Some(to) = step(lines, at, down) {
                    *at = to;
                }
            }
            Open::Picker(picker) if picker.person.is_none() => {
                let lines = self.pick_lines(&list, picker).into_iter();
                let plans = lines.map(|(p, _)| PickAt::Plan(list.plans[p].file.clone()));
                let person = (picker.pick == PickFor::Wait).then_some(PickAt::Person);
                if let Some(to) = step(plans.chain(person).collect(), &picker.at, down) {
                    picker.at = to;
                }
            }
            Open::Picker(_) => {}
        }
        if let Some(gesture) = &mut self.plan_gesture {
            gesture.open = open;
        }
    }

    /// "Something a person does…", and Back.
    pub(crate) fn pick_person(&mut self, open: bool) {
        if let Some(picker) = self.picker_mut().filter(|p| p.pick == PickFor::Wait) {
            picker.person = open.then(PersonForm::default);
            picker.at = PickAt::Person;
        }
    }

    /// The field Who: a person of the team by the id, `None` for the reader.
    pub(crate) fn pick_who(&mut self, who: Option<String>) {
        if let Some(picker) = self.picker_mut() {
            let people = picker.people.data();
            let who = people.and_then(|all| all.iter().find(|p| Some(&p.id.0) == who.as_ref()));
            let who = who.cloned();
            if let Some(person) = &mut picker.person {
                person.who = who;
            }
        }
    }

    pub(crate) fn pick_what(&mut self, what: String) {
        if let Some(person) = self.picker_mut().and_then(|p| p.person.as_mut()) {
            person.what = what;
        }
    }

    pub(crate) fn plan_people_answered(
        &mut self,
        id: u64,
        result: Result<MembersAnswer, Failure>,
        now: Millis,
    ) {
        if let Some(picker) = self.picker_mut() {
            let people = result.map(|a| a.members.into_iter().map(|m| m.person).collect());
            picker.people = std::mem::take(&mut picker.people).answer(id, people, now);
        }
    }

    pub(super) fn my_name(&self) -> Option<&str> {
        self.account.signed_in().map(|me| me.person.name.as_str())
    }

    // ---- The change on its way ----

    /// Whether a button that changes an order can be pressed.
    pub(crate) fn can_change_plans(&self) -> bool {
        self.connection.may_write() && !self.plan_act.busy()
    }

    /// Sends one change of a plan's lines. A second one waits until the first is answered and the
    /// plans are read again.
    pub(crate) fn change_plan(
        &mut self,
        out: &mut Vec<Out>,
        plan: PlanFile,
        ask: PlanAsk,
        now: Millis,
    ) {
        if !self.can_change_plans() {
            return;
        }
        let list = self.project_list(&plan.project, None);
        let Some((asked, order)) = list
            .at(&plan.file)
            .and_then(|at| Some((list.asked(at, &ask)?, list.plans[at].order.as_ref()?)))
        else {
            return;
        };
        let was = order.lines.clone();
        let text = |id: &String| ProjectFileId::new(id.clone());
        let mut body = LocalPlanOrderChange {
            change: Word(asked.change),
            plan: None,
            written: None,
            who: None,
            what: None,
            day: None,
        };
        match &ask {
            PlanAsk::WaitForPlan(file) | PlanAsk::PartOf(file) => body.plan = Some(text(file)),
            PlanAsk::WaitForYou { who, what } => {
                body.who = who.clone();
                body.what = Some(what.clone());
            }
            PlanAsk::WaitForPerson { who, what } => {
                body.who = Some(who.clone());
                body.what = Some(what.clone());
            }
            PlanAsk::NoWait(written) | PlanAsk::DidIt(written) => {
                body.written = Some(written.clone());
            }
            PlanAsk::Done => body.day = Some(iso_date(now, self.offset)),
            PlanAsk::NotPartOf | PlanAsk::NotDone => {}
        }
        let sent = PlanSent {
            plan,
            was,
            asked,
            what: SentWhat::Change(ask),
        };
        let body = serde_json::to_value(&body).expect("JSON");
        self.send_plan(out, "local_project_file_order", sent, body, now);
    }

    /// [Undo] of a change: the file gets its old content back, if nothing changed it since.
    pub(crate) fn take_plan_back(&mut self, out: &mut Vec<Out>, change: PlanChanged, now: Millis) {
        let PlanChanged {
            plan,
            asked,
            was,
            became,
            restore,
        } = change;
        let other = match asked.change {
            PlanChange::DidIt => you_do(&asked.other),
            _ => asked.other,
        };
        let sent = PlanSent {
            plan,
            was: became,
            asked: Asked {
                change: match asked.change {
                    PlanChange::WaitFor => PlanChange::NoWait,
                    PlanChange::NoWait | PlanChange::DidIt => PlanChange::WaitFor,
                    PlanChange::PartOf => PlanChange::NotPartOf,
                    PlanChange::NotPartOf => PlanChange::PartOf,
                    PlanChange::Done => PlanChange::NotDone,
                    PlanChange::NotDone => PlanChange::Done,
                },
                plan: asked.plan,
                other,
            },
            what: SentWhat::Back(was),
        };
        let body = serde_json::to_value(&restore).expect("JSON");
        self.send_plan(out, "local_project_file_restore", sent, body, now);
    }

    fn send_plan(
        &mut self,
        out: &mut Vec<Out>,
        route: &'static str,
        sent: PlanSent,
        body: serde_json::Value,
        now: Millis,
    ) {
        // Undo may be pressed before the plans are read again. That read has nothing more to tell.
        if matches!(self.plan_act, Act::Showing { .. }) {
            self.plan_act = Act::Idle;
        }
        self.plan_gesture = None;
        self.plan_at = Some(sent.plan.file.clone());
        self.step_undo(out, UndoEvent::Close, now);
        let at = [sent.plan.project.0.clone(), sent.plan.file.0.clone()];
        let at = [at[0].as_str(), at[1].as_str()];
        let generation = self.ask(out, Target::PlanOrder, route, &at, Some(body));
        let ask = sent;
        self.plan_act = std::mem::take(&mut self.plan_act).step(ActMove::Send { ask, generation });
    }

    /// The core's answer to a change. What was saved is shown and told at once; why something was
    /// not saved, once the plans are read again.
    pub(crate) fn plan_order_answered(
        &mut self,
        out: &mut Vec<Out>,
        id: u64,
        result: Result<serde_json::Value, Failure>,
        now: Millis,
    ) {
        let Act::Sent { ask, generation } = &self.plan_act else {
            return;
        };
        if *generation != id {
            return;
        }
        let sent = ask.clone();
        if let Ok(body) = &result
            && let SentWhat::Change(_) = sent.what
            && let Ok(answer) = serde_json::from_value::<LocalPlanOrderAnswer>(body.clone())
        {
            self.plan_saved(out, sent, answer, now);
        }
        // With the core gone nothing can be read: the next connection reads the plans again.
        let read = match self.connection.may_write() {
            true => self.read_plans(out, now),
            false => id + 1,
        };
        self.plan_act = std::mem::take(&mut self.plan_act).step(ActMove::Answered {
            generation: id,
            result: result.map(|_| ()),
            read,
        });
    }

    /// The line after a change that was saved, from the lines the plan has now.
    fn saved_line(&self, sent: &PlanSent, lines: &[String]) -> String {
        let (project, file) = (&sent.plan.project, &sent.plan.file);
        let before = self.project_list(project, Some((file, &sent.was)));
        let after = self.project_list(project, Some((file, lines)));
        let then = before.at(file).map(|plan| {
            let before = (&before.order, &before.stands[..]);
            plan_order::then(
                sent.asked.change,
                plan,
                before,
                (&after.order, &after.stands),
            )
        });
        sent.asked.saved(&then.unwrap_or(plan_order::Then::Nothing))
    }

    fn plan_saved(
        &mut self,
        out: &mut Vec<Out>,
        sent: PlanSent,
        answer: LocalPlanOrderAnswer,
        now: Millis,
    ) {
        let line = self.saved_line(&sent, &answer.order.lines);
        let became = answer.order.lines.clone();
        let mut plans = self.plans.data_mut().into_iter().flat_map(|l| &mut l.plans);
        if let Some(p) = plans.find(|p| p.file == sent.plan.file) {
            p.order = Some(answer.order);
            if answer.changed {
                p.changed_at = answer.server_time;
            }
        }
        let event = match answer.undo {
            Some(restore) => UndoEvent::Did(
                Done::PlanOrder(Box::new(PlanChanged {
                    plan: sent.plan,
                    asked: sent.asked,
                    was: sent.was,
                    became,
                    restore,
                })),
                line,
            ),
            None => UndoEvent::Tell(Told {
                line,
                plan: sent.plan,
                saved: true,
            }),
        };
        self.step_undo(out, event, now);
    }

    /// The plans were read again, or that failed: what waits for it is told, and what is open
    /// fits to the plans that are there.
    pub(crate) fn plans_were_read(&mut self, out: &mut Vec<Out>, generation: u64, now: Millis) {
        let fresh = matches!(self.plans, Load::Shown(_));
        self.fit_plan_gesture(out, now);
        // Without the plans nobody knows whether a change without an answer was saved.
        let unknown = matches!(
            &self.plan_act,
            Act::Showing {
                outcome: Outcome::Unknown(_),
                ..
            }
        );
        if unknown && !fresh {
            return;
        }
        let act = std::mem::take(&mut self.plan_act).step(ActMove::Read { generation });
        self.plan_act = match act {
            Act::Said { ask, outcome } => {
                self.tell_plan_outcome(out, ask, outcome, fresh, now);
                Act::Idle
            }
            act => act,
        };
    }

    /// Tells why a change was not saved; or that it was, when only its answer was lost.
    fn tell_plan_outcome(
        &mut self,
        out: &mut Vec<Out>,
        sent: PlanSent,
        outcome: Outcome,
        fresh: bool,
        now: Millis,
    ) {
        let list = self.project_list(&sent.plan.project, None);
        let at = list.at(&sent.plan.file);
        let lines = at
            .and_then(|at| list.plans[at].order.as_ref())
            .map(|o| &o.lines);
        let (failure, lost) = match outcome {
            Outcome::Done => return,
            Outcome::Unknown(failure) => (failure, true),
            Outcome::Refused(failure) | Outcome::Moved(failure) => (failure, false),
        };
        let done = lost
            && match &sent.what {
                SentWhat::Change(ask) => at.is_some_and(|at| list.says(at, ask)),
                SentWhat::Back(was) => lines == Some(was),
            };
        let told = match (done, &sent.what) {
            // An Undo that was done is told by the row alone.
            (true, SentWhat::Back(_)) => return,
            (true, SentWhat::Change(_)) => Told {
                line: self.saved_line(&sent, lines.map_or(&[], |l| l)),
                plan: sent.plan,
                saved: true,
            },
            (false, _) => {
                let stale = fresh && failure.code.as_deref() == Some(Code::Stale.as_str());
                let changed = stale.then(|| match at {
                    Some(at) => {
                        let time = hh_mm(list.plans[at].changed_at.into(), self.offset);
                        fill(plan_order::CHANGED_AT, &[("time", &time)])
                    }
                    None => plan_order::MOVED_OR_RENAMED.to_owned(),
                });
                Told {
                    line: sent.asked.not_saved(&changed.unwrap_or(failure.message)),
                    plan: sent.plan,
                    saved: false,
                }
            }
        };
        self.step_undo(out, UndoEvent::Tell(told), now);
    }

    /// The plan of a menu or a picker is gone: it closes, and a picker says so. Only the chosen
    /// plan is gone: the choice is empty again.
    fn fit_plan_gesture(&mut self, out: &mut Vec<Out>, now: Millis) {
        let Some(gesture) = &self.plan_gesture else {
            return;
        };
        let list = self.project_list(&gesture.plan.project, None);
        if list.at(&gesture.plan.file).is_none() {
            let told = matches!(gesture.open, Open::Picker(_)).then(|| Told {
                line: plan_order::MOVED_OR_RENAMED.to_owned(),
                plan: gesture.plan.clone(),
                saved: false,
            });
            self.plan_gesture = None;
            if let Some(told) = told {
                self.step_undo(out, UndoEvent::Tell(told), now);
            }
            return;
        }
        let gone = match &gesture.open {
            Open::Picker(p) => matches!(&p.at, PickAt::Plan(file) if list.at(file).is_none()),
            Open::Menu(_) => false,
        };
        if let Some(picker) = self.picker_mut().filter(|_| gone) {
            picker.at = PickAt::Gone;
        }
        self.ask_picks();
    }

    // ---- What is drawn ----

    fn plan_menu(&self, list: &PlanList, plan: usize) -> Vec<Vec<MenuLine>> {
        plan_order::menu(&list.order, &list.stands, plan, list.can_change(plan))
    }

    /// "…" on a plan; not with a core that knows no order.
    pub(super) fn plan_more(&self, list: &PlanList, plan: usize) -> Option<PlanMoreProps> {
        let p = list.plans[plan];
        p.order.as_ref()?;
        Some(PlanMoreProps {
            spoken: fill(plan_order::MORE_FOR, &[("name", &list.order.name(plan))]),
            action: Action::OpenPlanMenu {
                project: p.project.id.0.clone(),
                file: p.file.0.clone(),
            },
        })
    }

    /// The menu or the picker, while one is open.
    pub(super) fn plan_gesture_props(&self) -> Option<PlanGestureProps> {
        let gesture = self.plan_gesture.as_ref()?;
        let list = self.project_list(&gesture.plan.project, None);
        let plan = list.at(&gesture.plan.file)?;
        Some(match &gesture.open {
            Open::Menu(at) => {
                PlanGestureProps::Menu(self.plan_menu_props(&list, plan, at, &gesture.place))
            }
            Open::Picker(picker) => {
                PlanGestureProps::Picker(Box::new(self.plan_picker_props(&list, plan, picker)))
            }
        })
    }

    fn plan_menu_props(
        &self,
        list: &PlanList,
        plan: usize,
        at: &MenuLine,
        place: &PlanPlace,
    ) -> PlanMenuProps {
        let p = list.plans[plan];
        let (project, file) = (p.project.id.0.clone(), p.file.0.clone());
        let pick = |pick| Action::OpenPlanPicker {
            project: project.clone(),
            file: file.clone(),
            pick,
        };
        let change = |ask| change_action(p, ask);
        let mut lines: Vec<PlanMenuLineProps> = Vec::new();
        for (block, all) in self.plan_menu(list, plan).into_iter().enumerate() {
            for (i, line) in all.into_iter().enumerate() {
                let (action, changes) = match &line {
                    MenuLine::Open => match place {
                        PlanPlace::List { .. } => {
                            (Action::OpenPlanFile(project.clone(), file.clone()), false)
                        }
                        PlanPlace::Opened { .. } => {
                            let full = Action::OpenFileFullScreen(project.clone(), file.clone());
                            (full, false)
                        }
                    },
                    MenuLine::AddWait => (pick(PickFor::Wait), true),
                    MenuLine::MakePartOf => (pick(PickFor::Whole), true),
                    MenuLine::RemoveWait(wait) => (change(PlanAsk::NoWait(one_text(wait))), true),
                    MenuLine::RemoveFrom(_) => (change(PlanAsk::NotPartOf), true),
                    MenuLine::StartAnyway => (self.start_action(p), false),
                    MenuLine::MarkDone => (change(PlanAsk::Done), true),
                    MenuLine::NotDone => (change(PlanAsk::NotDone), true),
                };
                lines.push(PlanMenuLineProps {
                    words: line.words(),
                    begins: block > 0 && i == 0,
                    at: &line == at,
                    enabled: !changes || self.can_change_plans(),
                    action,
                });
            }
        }
        let on_return = lines.iter().find(|l| l.at && l.enabled);
        PlanMenuProps {
            file: p.file.0.clone(),
            spoken: fill(plan_order::MORE_FOR, &[("name", &list.order.name(plan))]),
            on_return: on_return.map(|l| l.action.clone()),
            lines,
        }
    }

    fn plan_picker_props(&self, list: &PlanList, plan: usize, picker: &Picker) -> PlanPickerProps {
        let (title, about) = match picker.pick {
            PickFor::Wait => (plan_order::WAIT_QUESTION, plan_order::WAIT_QUESTION_FOR),
            PickFor::Whole => (plan_order::PART_QUESTION, plan_order::PART_QUESTION_FOR),
        };
        let (body, on_return) = match &picker.person {
            None => {
                let props = self.pick_plan_props(list, plan, picker);
                let mut lines = props.lines.iter().chain(&props.person);
                let on_return = lines.find(|l| l.at).and_then(|l| l.action.clone());
                (PlanPickerBody::Plans(props), on_return)
            }
            Some(form) => {
                let props = self.pick_person_props(list, plan, picker, form);
                let on_return = props.on_save.clone();
                (PlanPickerBody::Person(props), on_return)
            }
        };
        let about = named(about, &list.order.name(plan));
        PlanPickerProps {
            file: list.plans[plan].file.0.clone(),
            title: title.to_owned(),
            spoken: format!("{title} {}", text_of(&about)),
            about,
            body,
            on_return,
        }
    }

    fn pick_plan_props(&self, list: &PlanList, plan: usize, picker: &Picker) -> PickPlanProps {
        let lines = self
            .pick_lines(list, picker)
            .into_iter()
            .map(|(other, why)| {
                let p = list.plans[other];
                let name = list.order.name(other);
                let under = match &why {
                    Some(why) => why.sentence(),
                    None => plan_order::state(&list.order, &list.stands, other),
                };
                let spoken = match why {
                    Some(_) => {
                        let why = small_first(&under);
                        let values = [("name", name.as_str()), ("why", &why)];
                        fill(plan_order::CANT_BE_CHOSEN, &values)
                    }
                    None => read_aloud([name.clone(), under.clone()]),
                };
                let action = change_action(list.plans[plan], picker.pick.ask(&p.file));
                PickLineProps {
                    file: Some(p.file.0.clone()),
                    agent: tools_of(p).first().map(|a| a.as_str().to_owned()),
                    name,
                    under,
                    at: matches!(&picker.at, PickAt::Plan(file) if file == &p.file),
                    can: why.is_none(),
                    action: (why.is_none() && self.can_change_plans()).then_some(action),
                    spoken,
                }
            });
        let lines: Vec<PickLineProps> = lines.collect();
        let message = match &picker.at {
            PickAt::Gone => Some(plan_order::PICKED_IS_GONE),
            _ if lines.is_empty() => Some(plan_order::NO_PLAN_FOUND),
            _ => None,
        };
        PickPlanProps {
            search: picker.search.clone(),
            search_hint: plan_order::SEARCH_PLANS.to_owned(),
            message: message.map(str::to_owned),
            person: (picker.pick == PickFor::Wait).then(|| PickLineProps {
                file: None,
                agent: None,
                name: plan_order::A_PERSON_DOES.to_owned(),
                under: String::new(),
                at: picker.at == PickAt::Person,
                can: true,
                action: Some(Action::PickPerson { open: true }),
                spoken: plan_order::A_PERSON_DOES.to_owned(),
            }),
            lines,
        }
    }

    fn pick_person_props(
        &self,
        list: &PlanList,
        plan: usize,
        picker: &Picker,
        form: &PersonForm,
    ) -> PickPersonProps {
        let me = self.account.signed_in().map(|me| &me.person);
        let what = form.what.trim().to_owned();
        let named = |person: &PersonRef| at_name(&person.name, &picker.people);
        // In a plan that nobody else sees the reader needs no name.
        let alone = is_private(list.plans[plan]);
        let who = match &form.who {
            Some(person) => named(person),
            None => me.filter(|_| !alone).and_then(named),
        };
        // Asked as the line would be read; the core reads it again from the text.
        let mut new = list.lines[plan].clone();
        new.waits.push(Wait {
            written: String::new(),
            what: match who.clone() {
                Some(who) => Waited::Named {
                    who,
                    what: what.clone(),
                },
                None => Waited::Owner(what.clone()),
            },
        });
        let why = plan_order::may(&list.facts(), self.my_name(), plan, &new, None).err();
        let can_save = why.is_none() && !what.is_empty() && self.can_change_plans();
        let ask = match (&form.who, who) {
            (None, who) => Some(PlanAsk::WaitForYou { who, what }),
            (Some(_), who) => who.map(|who| PlanAsk::WaitForPerson { who, what }),
        };
        let ask = ask.filter(|_| can_save);
        let others = picker
            .people
            .data()
            .into_iter()
            .flatten()
            .filter(|p| Some(&p.id) != me.map(|me| &me.id));
        let others = others.map(|p| (p.name.clone(), Some(p.id.0.clone())));
        let chosen = form.who.as_ref().map(|p| &p.id.0);
        let you = (plan_order::YOU.to_owned(), None);
        PickPersonProps {
            who_label: plan_order::WHO.to_owned(),
            who: [you]
                .into_iter()
                .chain(others)
                .map(|(name, id)| PickWhoProps {
                    name,
                    chosen: id.as_ref() == chosen,
                    action: Action::PickPlanWho(id),
                })
                .collect(),
            what_label: plan_order::WHAT.to_owned(),
            what: form.what.clone(),
            message: match &why {
                Some(why) => Some(why.refusal(None)),
                None => picker.people.failure().map(|f| f.message.clone()),
            },
            back: "Back".to_owned(),
            save: "Save".to_owned(),
            on_save: ask.map(|ask| change_action(list.plans[plan], ask)),
        }
    }
}

/// With a small letter at its front, as it goes on behind other words.
fn small_first(text: &str) -> String {
    let mut chars = text.chars();
    let first = chars.next().into_iter().flat_map(char::to_lowercase);
    first.chain(chars).collect()
}

/// The text by which a wait is taken away. Every other text that means it goes with it.
pub(super) fn one_text(wait: &WaitToEnd) -> String {
    wait.written.first().cloned().unwrap_or_default()
}

pub(super) fn change_action(p: &LocalPlanView, ask: PlanAsk) -> Action {
    Action::ChangePlan {
        project: p.project.id.0.clone(),
        file: p.file.0.clone(),
        ask,
    }
}

/// A sentence with one name in it, in its pieces.
fn named(template: &str, name: &str) -> Vec<PieceProps> {
    let mut out = Vec::new();
    for (i, text) in template.split("{name}").enumerate() {
        if i > 0 {
            out.push(Piece::Name(name.to_owned()));
        }
        if !text.is_empty() {
            out.push(Piece::Plain(text.to_owned()));
        }
    }
    pieces(&Sentence(out))
}
