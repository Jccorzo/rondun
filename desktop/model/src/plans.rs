//! Plans: every plan on this machine, from every tool, in one list, with its steps' progress,
//! the session that works on it, and Start for a plan no session works on. Built from the core's `local_plans` and the boards'
//! sessions; nothing here is stored.

use api::local::{LocalPlanView, PlanSummary};
use hot_ui::HotValue;
use rules::project_file::Visibility;
use rules::session::Agent;
use rules::{ClosedList, Millis};

use crate::app::{AppModel, WorkspaceFilter};
use crate::clock::when;
use crate::now::{Group, Row};
use crate::props::{EmptyProps, LookProps, PlanProgressProps, look_of, row_props};
use crate::style::StateStyle;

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

/// Where a plan stands, in the order the groups show.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, HotValue)]
pub enum PlanStage {
    /// Its session stopped or went quiet with steps left.
    NeedsYou,
    /// A session works on it, or some steps are done.
    InProgress,
    /// No step is done and no session works on it.
    NotStarted,
    /// Every step is done.
    Done,
}

impl PlanStage {
    pub fn title(self) -> &'static str {
        match self {
            PlanStage::NeedsYou => "Needs you",
            PlanStage::InProgress => "In progress",
            PlanStage::NotStarted => "Not started",
            PlanStage::Done => "Done",
        }
    }
}

/// Where a plan stands, from its steps and the group of the session that works on it.
/// A plan with every step done is done whatever its session does; a plan with no list of steps
/// is never done by itself.
pub fn stage(summary: &PlanSummary, session: Option<Group>) -> PlanStage {
    let left = summary.in_progress + summary.pending;
    if summary.done > 0 && left == 0 {
        return PlanStage::Done;
    }
    match session {
        Some(Group::NeedsYou) => PlanStage::NeedsYou,
        Some(Group::Working | Group::YourTurn | Group::TheirTurn) => PlanStage::InProgress,
        _ if summary.done > 0 || summary.in_progress > 0 => PlanStage::InProgress,
        _ => PlanStage::NotStarted,
    }
}

/// One plan in the list.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct PlanRowProps {
    pub project_id: String,
    pub file: String,
    pub title: String,
    pub project: String,
    pub path: String,
    /// "Only you" for a plan under `personal/`, else empty.
    pub visibility: String,
    /// The closed words of the tools that wrote or carried it, the first one first: the icons.
    pub agents: Vec<String>,
    /// "Claude Code", "Claude Code, then Antigravity", or "Written by hand".
    pub by: String,
    pub progress: Option<PlanProgressProps>,
    pub stage: PlanStage,
    /// "Approved" or "Not approved", when the person answered in the tool.
    pub approved: Option<String>,
    /// The session's state, when a session on the boards works on it.
    pub session_style: Option<StateStyle>,
    /// That session's id: the row opens it. Without one the row opens the file.
    pub session: Option<String>,
    /// "@Ana" or "Cloud", for a session that isn't the person's own on this machine.
    pub provenance: Option<String>,
    /// "11:57" today, else the date and the time.
    pub when: String,
    pub can_continue: bool,
    /// The tool Continue would start, as a closed word.
    pub suggested_target: Option<String>,
    pub direct_continue: bool,
    /// The tool Start would run, as a closed word. `None` when a session works on the plan,
    /// when Continue is offered, or when every step is done.
    pub start_with: Option<String>,
    /// What a screen reader reads for Start: "Start Q3 rollout with Claude Code", and the
    /// model and the effort picked for that tool, if any: "…with Claude Code (Opus, High)".
    pub start_spoken: Option<String>,
    /// What a screen reader reads.
    pub spoken: String,
}

/// A group of plans with its count.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct PlanGroupProps {
    pub title: String,
    /// The tool's closed word, for a group of one tool's plans.
    pub agent: Option<String>,
    pub rows: Vec<PlanRowProps>,
}

/// The Plans screen.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct PlansProps {
    pub search: String,
    pub look: LookProps,
    pub order: PlansOrder,
    pub groups: Vec<PlanGroupProps>,
    /// "7 plans · 2 need you · 3 in progress".
    pub sentence: String,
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

/// "Claude Code", "Claude Code, then Antigravity"; "Written by hand" when no session wrote it.
pub(crate) fn by_line(p: &LocalPlanView) -> String {
    let names: Vec<String> = tools_of(p).into_iter().map(label).collect();
    if names.is_empty() {
        "Written by hand".to_owned()
    } else {
        names.join(", then ")
    }
}

/// A word as `rules` says it, or as the core sent it when this version doesn't know it.
fn label<T: ClosedList>(w: &api::OpenWord<T>) -> String {
    w.known()
        .map_or_else(|| w.as_str().to_owned(), |k| k.label().to_owned())
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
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

    pub(crate) fn plan_row(&self, p: &LocalPlanView, rows: &[Row], now: Millis) -> PlanRowProps {
        let on_board = p
            .session
            .as_ref()
            .and_then(|s| rows.iter().find(|r| &r.session == s));
        let session = on_board.map(|r| row_props(r, now, self));
        let stage = stage(&p.summary, on_board.map(|r| r.group));
        let by = by_line(p);
        let progress = progress(&p.summary);
        let spoken = {
            let steps = progress
                .as_ref()
                .map(|g| format!(", {} of {} steps done", g.done, g.total))
                .unwrap_or_default();
            format!(
                "{}, {}, {}{}, {}",
                stage.title(),
                p.title,
                by,
                steps,
                p.project.name
            )
        };
        // A live session that isn't in "Needs you" shows its own state; an ended one shows none.
        let session_style = on_board
            .filter(|r| r.group != Group::Ended && stage != PlanStage::Done)
            .map(|r| r.style.clone());
        let can_continue =
            stage != PlanStage::Done && session.as_ref().is_some_and(|s| s.can_continue);
        // Start is for a plan nobody works on: no session on the boards, or one that ended or
        // went quiet. A stopped session offers Continue instead, which keeps its work.
        let idle = on_board.is_none_or(|r| matches!(r.group, Group::Quiet | Group::Ended));
        let went_on = on_board.is_some_and(|r| r.continued.is_some());
        let start_with = (stage != PlanStage::Done && !can_continue && idle && !went_on)
            .then(|| self.default_plan_provider());
        PlanRowProps {
            project_id: p.project.id.as_str().to_owned(),
            file: p.file.as_str().to_owned(),
            title: p.title.clone(),
            project: p.project.name.clone(),
            path: p.path.clone(),
            visibility: if p.visibility.known() == Some(Visibility::Personal) {
                label(&p.visibility)
            } else {
                String::new()
            },
            agents: {
                let mut agents: Vec<String> = Vec::new();
                for a in tools_of(p) {
                    if !agents.iter().any(|x| x == a.as_str()) {
                        agents.push(a.as_str().to_owned());
                    }
                }
                agents
            },
            by,
            progress,
            stage,
            approved: p.approved.map(|yes| {
                if yes {
                    "Approved".to_owned()
                } else {
                    "Not approved".to_owned()
                }
            }),
            session_style,
            session: on_board.map(|r| r.session.0.clone()),
            provenance: session.as_ref().and_then(|s| s.provenance.clone()),
            when: when(p.changed_at.into(), now, self.offset),
            can_continue,
            suggested_target: session.as_ref().and_then(|s| s.suggested_target.clone()),
            direct_continue: session.as_ref().is_some_and(|s| s.direct_continue),
            start_with: start_with.map(|a| a.as_str().to_owned()),
            start_spoken: start_with.map(|a| match self.launch_words(a) {
                Some(picked) => format!("Start {} with {} ({picked})", p.title, a.label()),
                None => format!("Start {} with {}", p.title, a.label()),
            }),
            spoken,
        }
    }

    /// The Plans screen: the plans of the picked workspace, grouped as the person chose.
    pub fn plans_props(&self, now: Millis) -> PlansProps {
        let rows = self.rows();
        let scoped = self.filtered_plans();
        let has_plans = !scoped.is_empty();
        let query = self.plans_search.to_lowercase();
        let mut list: Vec<PlanRowProps> = scoped
            .into_iter()
            .filter(|p| crate::props::matches_list(&query, [&p.title, &p.project.name, &p.path]))
            .map(|p| self.plan_row(p, &rows, now))
            .collect();
        let needs = list
            .iter()
            .filter(|r| r.stage == PlanStage::NeedsYou)
            .count();
        let moving = list
            .iter()
            .filter(|r| r.stage == PlanStage::InProgress)
            .count();
        let mut sentence = plural(list.len(), "plan", "plans");
        if needs > 0 {
            sentence.push_str(&format!(
                " · {needs} need{} you",
                if needs == 1 { "s" } else { "" }
            ));
        }
        if moving > 0 {
            sentence.push_str(&format!(" · {moving} in progress"));
        }

        // The core lists the plan changed last first; a stable sort keeps that inside a group.
        let key = |r: &PlanRowProps| match self.plans_order {
            PlansOrder::ByStatus => (r.stage as u8, String::new()),
            PlansOrder::ByProvider => {
                // The tools in the order `rules` lists them; plans nobody's session wrote last.
                let at = r
                    .agents
                    .first()
                    .and_then(|w| Agent::parse(w))
                    .and_then(|a| Agent::ALL.iter().position(|x| *x == a))
                    .map_or(u8::MAX - 1, |i| i as u8);
                let at = if r.agents.is_empty() { u8::MAX } else { at };
                (at, r.agents.first().cloned().unwrap_or_default())
            }
            PlansOrder::ByProject => (0, r.project.to_lowercase()),
        };
        list.sort_by_key(key);
        let mut groups: Vec<PlanGroupProps> = Vec::new();
        for r in list {
            let (title, agent) = match self.plans_order {
                PlansOrder::ByStatus => (r.stage.title().to_owned(), None),
                PlansOrder::ByProvider => match r.agents.first() {
                    Some(w) => (
                        Agent::parse(w).map_or_else(|| w.clone(), |a| a.label().to_owned()),
                        Some(w.clone()),
                    ),
                    None => ("Written by hand".to_owned(), None),
                },
                PlansOrder::ByProject => (r.project.clone(), None),
            };
            match groups.last_mut() {
                Some(g) if g.title == title => g.rows.push(r),
                _ => groups.push(PlanGroupProps {
                    title,
                    agent,
                    rows: vec![r],
                }),
            }
        }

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
            groups,
            sentence,
            empty,
            read_only: !self.connection.may_write(),
            has_projects,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn steps(done: u32, in_progress: u32, pending: u32) -> PlanSummary {
        PlanSummary {
            done,
            in_progress,
            pending,
            dropped: 0,
            current_step: None,
        }
    }

    #[test]
    fn a_plans_stage_follows_its_steps_then_its_session() {
        // Every step done: done, whatever the session does.
        assert_eq!(
            stage(&steps(3, 0, 0), Some(Group::NeedsYou)),
            PlanStage::Done
        );
        assert_eq!(stage(&steps(3, 0, 0), None), PlanStage::Done);
        // Steps left and a stopped session: it needs the person.
        assert_eq!(
            stage(&steps(1, 1, 2), Some(Group::NeedsYou)),
            PlanStage::NeedsYou
        );
        // A session works on it, even before the first step is ticked.
        assert_eq!(
            stage(&steps(0, 0, 4), Some(Group::Working)),
            PlanStage::InProgress
        );
        assert_eq!(
            stage(&steps(0, 0, 4), Some(Group::YourTurn)),
            PlanStage::InProgress
        );
        // Started, and its session ended or is gone.
        assert_eq!(
            stage(&steps(1, 0, 2), Some(Group::Ended)),
            PlanStage::InProgress
        );
        assert_eq!(stage(&steps(0, 1, 2), None), PlanStage::InProgress);
        // Nothing done, nobody on it; a plan with no list of steps is never done by itself.
        assert_eq!(stage(&steps(0, 0, 3), None), PlanStage::NotStarted);
        assert_eq!(stage(&steps(0, 0, 0), None), PlanStage::NotStarted);
        assert_eq!(
            stage(&steps(0, 0, 0), Some(Group::Quiet)),
            PlanStage::NotStarted
        );
        // Only dropped steps: nothing was done.
        let mut dropped = steps(0, 0, 0);
        dropped.dropped = 2;
        assert_eq!(stage(&dropped, None), PlanStage::NotStarted);
    }
}
