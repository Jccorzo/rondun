//! The plans of the opened project: its tab, and the plan opened there with the box that says how
//! it stands to the others.

use super::change::{change_action, one_text};
use super::*;
use crate::app::{Screen, Section};
use crate::files::FileOrder;
use api::ProjectId;
use rules::plan_order::{BoxButton, BoxItem, BoxRow, MenuLine};

/// The plans of the opened project.
#[derive(Clone, Debug, Default, PartialEq, HotValue)]
pub struct ProjectPlansProps {
    /// The file of every plan here, also of a part that has no row of its own: Docs leaves them
    /// out.
    pub files: Vec<String>,
    pub header: PlansHeaderProps,
    /// An order is written here: "Order" stands before Name and Updated.
    pub has_order: bool,
    /// `None`: "Order" is chosen.
    pub sort: Option<FileOrder>,
    /// Under Order as on the Plans screen; else all rows in one group without a title. No row has
    /// a button here.
    pub groups: Vec<PlanGroupProps>,
    /// The file of the row that Tab leads to.
    pub stop: Option<String>,
    pub opened: Option<PlanOpenedProps>,
    /// The menu or the picker of the opened plan.
    pub gesture: Option<PlanGestureProps>,
    /// Said instead of the list when it is empty.
    pub message: Option<String>,
}

/// The opened plan, from the top.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct PlanOpenedProps {
    pub file: String,
    /// The row it is drawn under where the window is narrow: its own, or that of the plan it is a
    /// part of.
    pub row: Option<String>,
    /// The lock; else the sign of the team.
    pub private: bool,
    /// The full title.
    pub title: String,
    pub state: PlanStateProps,
    pub progress: Option<PlanProgressProps>,
    /// Start or Continue, where its row on the Plans screen has it.
    pub button: Option<PlanButtonProps>,
    /// Its own "…".
    pub more: Option<PlanMoreProps>,
    pub path: String,
    /// How it stands to the others. Empty: no box.
    pub rows: Vec<PlanBoxRowProps>,
    /// Its text below, without the lines about order: the box says them.
    pub text: Option<String>,
}

/// One row of the box.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct PlanBoxRowProps {
    /// "Waits for". `None`: what its reader is warned of, over the whole width.
    pub title: Option<String>,
    pub items: Vec<PlanBoxItemProps>,
    /// The sentences below the items.
    pub says: Vec<Vec<PieceProps>>,
    /// All of it, for a screen reader.
    pub spoken: String,
}

/// One plan or one wait in the box.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct PlanBoxItemProps {
    /// The name of a plan leads to it ([`PieceProps::open`]).
    pub words: Vec<PieceProps>,
    /// The lines under it, more quiet.
    pub under: Vec<Vec<PieceProps>>,
    /// "Remove wait", "Remove", "I did it" or "Do this first".
    pub button: Option<PlanButtonProps>,
}

impl AppModel {
    /// The plans of the opened project; nothing when none is open.
    pub(crate) fn project_plans_props(&self, now: Millis) -> ProjectPlansProps {
        let (Some(project), Some(all)) = (&self.files.open, self.plans.data()) else {
            return ProjectPlansProps {
                message: Some(match self.plans.failure() {
                    Some(why) => why.message.clone(),
                    None => "Loading plans…".into(),
                }),
                ..ProjectPlansProps::default()
            };
        };
        let here = all.plans.iter().filter(|p| &p.project.id == project);
        let list = self.plan_list(here.collect(), None);
        let has_order = !list.ordered.is_empty();
        let sort = match self.files.browser.plans {
            None if has_order => None,
            chosen => Some(chosen.unwrap_or(FileOrder::Recent)),
        };
        let groups = match sort {
            None => self.plan_groups(&list, None, RowOf::Tab, now),
            Some(sort) => self.sorted_plans(&list, sort, now),
        };
        let groups = self.held_groups(groups, |file| {
            let plan = list.plans.iter().position(|p| p.file.as_str() == file)?;
            Some(self.tab_row(&list, plan, sort.is_some(), now))
        });
        let opened = self.files.history.as_ref().and_then(|h| {
            let mut plans = list.plans.iter();
            let plan = plans.position(|p| p.file == h.file && p.project.id == h.project)?;
            let text = h.content.data().and_then(|c| c.text.as_deref());
            Some(PlanOpenedProps {
                row: list.row_of(&groups, &h.file).cloned(),
                ..self.opened_plan(&list, plan, text)
            })
        });
        ProjectPlansProps {
            files: list.plans.iter().map(|p| p.file.0.clone()).collect(),
            header: plans_header(&list, None, &groups),
            has_order,
            sort,
            stop: self.plan_stop(&list, &groups),
            message: list.plans.is_empty().then(|| match self.plans.failure() {
                Some(why) => why.message.clone(),
                None => "No plans in this project yet.".into(),
            }),
            groups,
            opened,
            gesture: self.plan_gesture_props(),
        }
    }

    /// All plans of a list under each other, without a title.
    fn sorted_plans(&self, list: &PlanList, sort: FileOrder, now: Millis) -> Vec<PlanGroupProps> {
        let mut plans: Vec<usize> = (0..list.plans.len()).collect();
        let title = |plan: &usize| list.order.title(*plan).to_lowercase();
        match sort {
            // The list is so already. Two of one time keep their order both ways.
            FileOrder::Recent => {}
            FileOrder::Oldest => plans.sort_by_key(|p| list.plans[*p].changed_at),
            FileOrder::Name => plans.sort_by_cached_key(title),
            FileOrder::NameDesc => plans.sort_by_cached_key(|p| Reverse(title(p))),
        }
        if plans.is_empty() {
            return Vec::new();
        }
        let rows = plans.iter().map(|p| self.tab_row(list, *p, true, now));
        vec![PlanGroupProps {
            rows: rows.collect(),
            ..PlanGroupProps::default()
        }]
    }

    /// One plan of the tab. `alone`: no title of a group says where it stands, so the row does.
    fn tab_row(&self, list: &PlanList, plan: usize, alone: bool, now: Millis) -> PlanRowProps {
        PlanRowProps {
            state: alone.then(|| state_of(list, plan)),
            ..self.plan_row(list, plan, RowOf::Tab, now)
        }
    }

    fn opened_plan(&self, list: &PlanList, plan: usize, text: Option<&str>) -> PlanOpenedProps {
        let p = list.plans[plan];
        let can_change = list.can_change(plan);
        let row = plan_order::row(&list.order, &list.stands, plan, can_change);
        let rows = plan_order::opened(&list.order, &list.stands, plan, can_change);
        let box_row = |row: &BoxRow| {
            let title = row.title.map(str::to_owned);
            let items = row.items.iter().map(|item| self.box_item(list, plan, item));
            let items: Vec<PlanBoxItemProps> = items.collect();
            let says: Vec<Vec<PieceProps>> = row.says.iter().map(pieces).collect();
            let lines = items
                .iter()
                .flat_map(|i| std::iter::once(&i.words).chain(&i.under))
                .chain(&says);
            let spoken = read_aloud(title.clone().into_iter().chain(lines.map(|l| text_of(l))));
            PlanBoxRowProps {
                title,
                items,
                says,
                spoken,
            }
        };
        PlanOpenedProps {
            file: p.file.0.clone(),
            row: None,
            private: is_private(p),
            title: p.title.clone(),
            state: state_of(list, plan),
            progress: progress(&p.summary),
            button: match &row.button {
                // It stands in the box, at the wait it ends.
                Button::DidIt(_) | Button::DoThisFirst(_) => None,
                button => self.plan_button(list, plan, button),
            },
            more: self.plan_more(list, plan),
            path: p.path.clone(),
            rows: rows.iter().map(box_row).collect(),
            text: text.map(|text| match p.order {
                Some(_) => without_order(text),
                None => text.to_owned(),
            }),
        }
    }

    fn box_item(&self, list: &PlanList, plan: usize, item: &BoxItem) -> PlanBoxItemProps {
        let p = list.plans[plan];
        let quiet = |label: &str, spoken: MenuLine, ask: PlanAsk| PlanButtonProps {
            primary: false,
            label: label.to_owned(),
            agent: None,
            spoken: spoken.words(),
            action: change_action(p, ask),
            enabled: self.can_change_plans(),
        };
        let button = item.button.as_ref().map(|button| match button {
            BoxButton::DidIt(wait) => self.did_it(p, wait),
            BoxButton::DoThisFirst(wait) => self.do_this_first(list, plan, wait),
            BoxButton::RemoveWait(wait) => quiet(
                plan_order::REMOVE_WAIT,
                MenuLine::RemoveWait(wait.clone()),
                PlanAsk::NoWait(one_text(wait)),
            ),
            BoxButton::Remove => {
                let whole = item.plan.map(|whole| list.order.name(whole));
                let spoken = MenuLine::RemoveFrom(whole.unwrap_or_default());
                quiet(plan_order::REMOVE, spoken, PlanAsk::NotPartOf)
            }
        });
        let under = item.under.iter();
        PlanBoxItemProps {
            words: linked(list, &item.words, item.plan.as_slice()),
            under: under.map(|line| linked(list, line, &item.first)).collect(),
            button,
        }
    }

    /// The way back from the opened project.
    pub(crate) fn project_back(&self) -> crate::files::ProjectBackProps {
        match self.files.from_plans {
            Some(_) => crate::files::ProjectBackProps {
                label: "← Plans".into(),
                action: Action::BackToPlans,
            },
            None => crate::files::ProjectBackProps::projects(),
        }
    }

    /// An arrow key in a list of plans: the row below the one the keys are at, or above it.
    pub(crate) fn step_plan(&mut self, down: bool, now: Millis) {
        let (groups, stop) = match self.screen {
            Screen::Section(Section::Plans) => {
                let p = self.plans_props(now);
                (p.groups, p.stop)
            }
            Screen::Section(Section::Files) => {
                let p = self.project_plans_props(now);
                (p.groups, p.stop)
            }
            _ => return,
        };
        let rows: Vec<String> = groups
            .into_iter()
            .flat_map(|g| g.rows)
            .map(|r| r.file)
            .collect();
        let Some(at) = rows.iter().position(|r| Some(r) == stop.as_ref()) else {
            return;
        };
        let to = if down { at + 1 } else { at.saturating_sub(1) };
        if let Some(file) = rows.get(to.min(rows.len() - 1)) {
            self.plan_at = Some(ProjectFileId::new(file.clone()));
        }
    }

    /// Whether a project has this plan in its tab, or any at all.
    pub(crate) fn project_has_plan(
        &self,
        project: &ProjectId,
        file: Option<&ProjectFileId>,
    ) -> bool {
        self.plans.data().is_some_and(|list| {
            list.plans
                .iter()
                .any(|p| &p.project.id == project && file.is_none_or(|f| f == &p.file))
        })
    }
}

/// The text of a plan without its lines about order.
fn without_order(text: &str) -> String {
    let lines = rules::plan_lines::lines(text);
    let mut lines = lines.iter().peekable();
    let stays = |line: &&str| {
        let line = line.trim_end_matches(['\r', '\n']);
        lines.next_if(|order| *order == line).is_none()
    };
    text.split_inclusive('\n').filter(stays).collect()
}

/// Where a plan stands, where no title of a group says it.
fn state_of(list: &PlanList, plan: usize) -> PlanStateProps {
    let place = list.stands[plan].place;
    // Without an order nothing else is known of a plan without steps.
    let bare = progress(&list.plans[plan].summary).is_none() && !list.is_ordered(plan);
    PlanStateProps {
        words: match place {
            Place::NotStarted if bare => "Untracked".to_owned(),
            place => place.label().to_owned(),
        },
        tone: match place {
            Place::NeedsYou => Tone::Warn,
            Place::InProgress => Tone::Wait,
            Place::CanStart | Place::Waits | Place::NotStarted => Tone::Off,
            Place::Done => Tone::Ok,
        },
        note: bare.then(|| "No checklist".to_owned()),
    }
}

/// A sentence whose names, from the first one on, lead to these plans.
fn linked(list: &PlanList, sentence: &Sentence, plans: &[usize]) -> Vec<PieceProps> {
    let mut plans = plans.iter();
    let mut out = pieces(sentence);
    for piece in out.iter_mut().filter(|p| p.name) {
        piece.open = plans.next().map(|plan| {
            let p = list.plans[*plan];
            Action::OpenPlanFile(p.project.id.0.clone(), p.file.0.clone())
        });
    }
    out
}
