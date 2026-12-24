//! Links between sessions on the local socket (`rules::session_link`): the ones the person made,
//! the sessions rondun asks about, and the sessions the person may choose from. A link is
//! history: nothing here starts or stops a tool, or moves a claim.

use super::FilesError;
use super::views::{
    NamedIn, PlanFile, normalize_slashes, read_plan_markdown, repository_ref, shown_title,
    worked_plans,
};
use api::local::{
    LinkChoice, LinkChoices, LinkDecision, LinkEnd, LinkPlan, LinkSuggestion, SessionLink,
};
use api::views::action_views;
use api::{ProjectFileId, ProjectId, SessionId, Time};
use rules::actions::{Actor, Surface, session_link_actions};
use rules::people::Role;
use rules::repository::Home;
use rules::session_link::{self as link, After, LinkReason, LinkState};
use rules::{Code, Millis, Refusal};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use store::{LinkCandidate, LinkSaid, Near, RepositoryRow, SessionRow, Store};

/// The sessions named to the person for one that stopped. They choose among more in the picker.
const SUGGESTIONS: usize = 5;
/// The most plans of one session the person chooses from.
const PLANS: usize = 20;

/// A session that stopped, with what is looked for in the others.
struct Source {
    session: SessionRow,
    plan: Option<Plan>,
    folder: Option<PathBuf>,
}

/// The plan it worked on.
struct Plan {
    project: String,
    path: String,
    named: NamedIn,
    /// Other files of the project whose path ends in this one's.
    longer: Vec<String>,
}

impl Source {
    fn of(
        store: &mut Store,
        folders: &platform::Folders,
        session: SessionRow,
        plan: Option<&PlanFile>,
    ) -> Result<Source, FilesError> {
        let own = store.project_of(&session.repository_id)?.map(|p| p.id);
        let plan = match plan {
            Some((project, file)) => {
                let end = format!("/{}", file.path);
                Some(Plan {
                    named: NamedIn::of(folders, project, own.as_deref()),
                    longer: store
                        .files(&project.id)?
                        .into_iter()
                        .filter(|f| f.path.ends_with(&end))
                        .map(|f| f.path)
                        .collect(),
                    project: project.id.clone(),
                    path: file.path.clone(),
                })
            }
            None => None,
        };
        Ok(Source {
            folder: folder(store, &session)?,
            session,
            plan,
        })
    }

    /// Why `other`, of this repository or another one of its project, looks like the one that
    /// went on with this session's work, and when it did what says so.
    fn went_on_in(
        &self,
        store: &mut Store,
        other: &SessionRow,
        now: Millis,
    ) -> Result<Option<(LinkReason, Millis)>, FilesError> {
        let did = store.work_after(&self.session, other, now)?;
        let mut after = After {
            attended: other.attended,
            same_folder: None,
            came_from: did.came_from,
            worked_at: did.worked_at,
            wrote_plan_at: None,
            given_plan_at: None,
            edited_at: did.edited_at,
            claimed_item_at: did.claimed_item_at,
        };
        if let Some(plan) = &self.plan {
            let named = did.prompts.iter().find(|(_, text)| {
                let text = normalize_slashes(text);
                plan.named.names(&text, &plan.path)
                    && !plan.longer.iter().any(|p| plan.named.names(&text, p))
            });
            after.given_plan_at = named.map(|(at, _)| *at);
            let mut rows = store.session_access(&other.id)?;
            for earlier in store.earlier_sessions(other, now)? {
                rows.extend(store.session_access(&earlier.id)?);
            }
            for row in rows {
                if row.project_id != plan.project || row.path != plan.path {
                    continue;
                }
                // The first time after the stop, so that more work on the plan takes no reason
                // away. Of a file it had opened before, only the last time is known.
                let Some(at) = [row.first_at, row.at]
                    .into_iter()
                    .find(|at| at.is_after(self.session.worked_at))
                else {
                    continue;
                };
                if row.access == "write" {
                    after.wrote_plan_at = Some(after.wrote_plan_at.map_or(at, |x| x.min(at)));
                } else if row.source != store::BRIEFING {
                    after.given_plan_at = Some(after.given_plan_at.map_or(at, |x| x.min(at)));
                }
            }
        }
        // Most sessions have nothing to do with this one: look at the folders only of the others.
        if link::suggest(self.session.worked_at, &after).is_none() && after.given_plan_at.is_none()
        {
            return Ok(None);
        }
        // Two repositories have two folders, which says nothing.
        if self.session.repository_id == other.repository_id
            && let (Some(this), Some(other)) = (&self.folder, folder(store, other)?)
        {
            after.same_folder = Some(*this == other);
        }
        Ok(link::suggest(self.session.worked_at, &after))
    }
}

/// The folder a session works in, its links followed: two tools may name one folder in two ways.
fn folder(store: &mut Store, session: &SessionRow) -> Result<Option<PathBuf>, FilesError> {
    Ok(store.session_folder(session)?.map(|f| {
        let path = Path::new(&f);
        platform::canonical_path(path).unwrap_or_else(|_| path.to_path_buf())
    }))
}

/// The repositories of this machine.
struct Repositories(Vec<RepositoryRow>);

impl Repositories {
    fn of_session(&self, session: &SessionRow) -> Option<&RepositoryRow> {
        self.0.iter().find(|r| r.id == session.repository_id)
    }

    /// The team server knows this session: a join didn't leave it behind.
    fn in_team(
        &self,
        store: &mut Store,
        session: &SessionRow,
        now: Millis,
    ) -> Result<bool, FilesError> {
        let repository = self.of_session(session);
        Ok(repository.is_some_and(|r| r.home == Home::Team)
            && !store.left_behind(&session.id, now)?)
    }

    /// One end of a pair, with its repository when the other end is in another one.
    fn end(
        &self,
        store: &mut Store,
        folders: &platform::Folders,
        session: &SessionRow,
        other: &SessionRow,
        now: Millis,
    ) -> LinkEnd {
        let repository = self
            .of_session(session)
            .filter(|r| r.id != other.repository_id);
        LinkEnd {
            session: SessionId::new(&session.id),
            agent: session.agent.into(),
            title: shown_title(store, folders, session, now),
            machine: None,
            person: None,
            repository: repository.cloned().map(repository_ref),
        }
    }
}

/// The links and the suggestions, for the sessions summary and as the answer to a decision.
pub fn session_links(
    store: &mut Store,
    folders: &platform::Folders,
    surface: Surface,
    now: Millis,
) -> Result<api::local::SessionLinks, FilesError> {
    let repositories = Repositories(store.repositories(now)?);
    // Both sessions are of this machine's person.
    let actions = action_views(session_link_actions(&Actor {
        surface,
        role: Some(Role::Owner),
        is_holders_person: true,
        is_sender: true,
    }));
    let mut links = Vec::new();
    let mut continued = Vec::new();
    for l in store.session_links(now)? {
        if l.current {
            continued.push(l.from.id.clone());
        }
        let limit = l.from.limit_resets_at.map(Time::from);
        links.push(SessionLink {
            from: repositories.end(store, folders, &l.from, &l.to, now),
            to: repositories.end(store, folders, &l.to, &l.from, now),
            stopped_at: l.from_at.into(),
            back_at: l.back_at.map(Into::into),
            current: l.current,
            pause_reason: l.from.pause_reason.filter(|_| l.current).map(Into::into),
            limit_resets_at: limit.filter(|_| l.current),
            actions: actions.clone(),
        });
    }
    let mut suggestions = Vec::new();
    let questions = store.settings(now)?.link_questions.and_then(|q| q.known());
    if questions.unwrap_or_default().asks() {
        for r in &repositories.0 {
            for s in store.open_sessions(&r.id, now)? {
                if link::may_ask(s.state, s.word, s.started_at, s.worked_at, now)
                    && !continued.contains(&s.id)
                {
                    suggest(store, folders, &repositories, s, now, &mut suggestions)?;
                }
            }
        }
    }
    Ok(api::local::SessionLinks {
        machine: api::MachineId::new(store.this_machine(now)?),
        links,
        suggestions,
    })
}

/// Adds the sessions that look like they went on with the work of `session`.
fn suggest(
    store: &mut Store,
    folders: &platform::Folders,
    repositories: &Repositories,
    session: SessionRow,
    now: Millis,
    out: &mut Vec<LinkSuggestion>,
) -> Result<(), FilesError> {
    let others = store.worked_after(&session, session.worked_at + link::SUGGEST_WITHIN, now)?;
    if others.is_empty() {
        return Ok(());
    }
    let dismissed = store.dismissed_links(&session)?;
    let plans = worked_plans(store, folders, &session, 1, now)?;
    let source = Source::of(store, folders, session, plans.first())?;
    let mut found = 0;
    for other in others.iter().filter(|s| !dismissed.contains(&s.id)) {
        if let Some((reason, at)) = source.went_on_in(store, other, now)? {
            out.push(LinkSuggestion {
                from: SessionId::new(&source.session.id),
                stopped_at: source.session.worked_at.into(),
                to: repositories.end(store, folders, other, &source.session, now),
                reason: reason.into(),
                at: at.into(),
            });
            found += 1;
            if found == SUGGESTIONS {
                break;
            }
        }
    }
    Ok(())
}

/// `local_session_links`: the sessions the person may link this one to, the ones rondun would
/// ask about first, then the nearest repository's, and in each the one that worked last.
pub fn choices(
    store: &mut Store,
    folders: &platform::Folders,
    session: &str,
    now: Millis,
) -> Result<LinkChoices, FilesError> {
    let this = store.newest_session(session, now)?;
    let (went_on, came_from) = store.link_candidates(&this.id, now)?;
    let mut picker = Picker {
        folders,
        repositories: Repositories(store.repositories(now)?),
        in_team: false,
        titles: HashMap::new(),
        now,
    };
    picker.in_team = picker.repositories.in_team(store, &this, now)?;
    let plans = worked_plans(store, folders, &this, PLANS, now)?;
    let source = Source::of(store, folders, this.clone(), plans.first())?;
    let mut after = Vec::with_capacity(went_on.len());
    for c in went_on {
        let reason = if may_have_a_reason(&c) {
            source.went_on_in(store, &c.other, now)?
        } else {
            None
        };
        after.push(picker.choice(store, &this, c, reason, Vec::new())?);
    }
    let mut before = Vec::with_capacity(came_from.len());
    for c in came_from {
        let plans = worked_plans(store, folders, &c.other, PLANS, now)?;
        let reason = if may_have_a_reason(&c) {
            let source = Source::of(store, folders, c.other.clone(), plans.first())?;
            source.went_on_in(store, &this, now)?
        } else {
            None
        };
        before.push(picker.choice(store, &this, c, reason, plans)?);
    }
    after.sort_by_key(|c| c.reason.is_none());
    before.sort_by_key(|c| c.reason.is_none());
    Ok(LinkChoices {
        session: SessionId::new(&this.id),
        went_on: after,
        came_from: before,
        plans: picker.plans(plans),
    })
}

/// rondun asks only within one project, and only about where a session's work is now.
fn may_have_a_reason(c: &LinkCandidate) -> bool {
    c.near != Near::Elsewhere && c.back_at.is_none()
}

/// What every choice of one answer needs.
struct Picker<'a> {
    folders: &'a platform::Folders,
    repositories: Repositories,
    /// Whether the team server knows the session the picker is for.
    in_team: bool,
    /// The titles of the plans, by file: many sessions work on one plan.
    titles: HashMap<String, String>,
    now: Millis,
}

impl Picker<'_> {
    fn choice(
        &mut self,
        store: &mut Store,
        this: &SessionRow,
        c: LinkCandidate,
        reason: Option<(LinkReason, Millis)>,
        plans: Vec<PlanFile>,
    ) -> Result<LinkChoice, FilesError> {
        let (other, now) = (&c.other, self.now);
        Ok(LinkChoice {
            stopped_at: c.stopped_at.into(),
            back_at: c.back_at.map(Into::into),
            word: other.word.into(),
            worked_at: other.worked_at.into(),
            folder: store.session_folder(other)?,
            reason: reason.map(|(r, _)| r.into()),
            in_team: self.in_team && self.repositories.in_team(store, other, now)?,
            other: self.repositories.end(store, self.folders, other, this, now),
            plans: self.plans(plans),
        })
    }

    fn plans(&mut self, plans: Vec<PlanFile>) -> Vec<LinkPlan> {
        let plan = |(project, file): PlanFile| {
            let title = self.titles.entry(file.id.clone()).or_insert_with(|| {
                let text = read_plan_markdown(self.folders, &project, &file);
                rules::project_file::plan_title(&file.path, text.as_deref())
            });
            LinkPlan {
                project: ProjectId::new(project.id),
                file: ProjectFileId::new(file.id),
                title: title.clone(),
                path: file.path,
            }
        };
        plans.into_iter().map(plan).collect()
    }
}

/// `local_link_decide`: keeps what the person said about a pair. Only a person says it.
pub fn decide(
    store: &mut Store,
    folders: &platform::Folders,
    decision: &LinkDecision,
    surface: Surface,
    now: Millis,
) -> Result<api::local::SessionLinks, FilesError> {
    if !surface.is_person() {
        return Err(FilesError::Refused(Refusal::with_message(
            Code::NotAllowed,
            "Only a person links sessions.",
        )));
    }
    let state = decision.decision.0;
    let mut plans = Vec::new();
    if state == LinkState::Linked {
        let from = store.newest_session(decision.from.as_str(), now)?;
        plans = worked_plans(store, folders, &from, PLANS, now)?;
    }
    let chosen = decision
        .plan
        .as_ref()
        .filter(|_| state == LinkState::Linked);
    if chosen.is_some_and(|id| !plans.iter().any(|(_, f)| f.id == id.as_str())) {
        return Err(FilesError::Refused(Refusal::new(Code::Stale)));
    }
    let said = LinkSaid {
        from: decision.from.as_str(),
        to: decision.to.as_str(),
        stopped_at: Millis(decision.stopped_at.0),
        back_at: decision.back_at.map(|t| Millis(t.0)),
        state,
        plan: chosen.map(|id| id.as_str()),
        first_plan: plans.first().map(|(_, f)| f.id.as_str()),
    };
    store.decide_link(&said, now)?;
    session_links(store, folders, surface, now)
}
