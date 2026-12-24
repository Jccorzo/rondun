//! Links between sessions on the local socket (`rules::session_link`): the ones the person made,
//! the sessions rondun asks about, and the sessions the person may choose from. A link is
//! history: nothing here starts or stops a tool, or moves a claim.

use super::FilesError;
use super::views::{
    EarlierStop, NamedIn, PlanFile, PlanSearch, normalize_slashes, read_plan_markdown,
    repository_ref, shown_title, worked_plans,
};
use api::local::{
    LinkChoice, LinkChoices, LinkDecision, LinkEnd, LinkPlan, LinkSuggestion, SessionLink,
};
use api::views::{ActionView, RepositoryRef, action_views};
use api::{ProjectFileId, ProjectId, SessionId, Time};
use rules::actions::{Actor, Surface, session_link_actions};
use rules::people::Role;
use rules::repository::Home;
use rules::session_link::{self as link, After, LinkReason, LinkState};
use rules::{Code, Millis, Refusal};
use std::cmp::Reverse;
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::path::{Path, PathBuf};
use store::{
    LinkCandidate, LinkSaid, Near, RemoteCandidate, RepositoryRow, SessionRow, Store, TeamLinkRow,
};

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
    /// The session's own project has it.
    is_own: bool,
    /// Other files of the project whose path ends in this one's.
    longer: Vec<String>,
}

impl Source {
    fn of(
        store: &mut Store,
        search: &mut PlanSearch<'_>,
        session: SessionRow,
        plan: Option<&PlanFile>,
    ) -> Result<Source, FilesError> {
        let own = store.project_of(&session.repository_id)?.map(|p| p.id);
        let plan = match plan {
            Some((project, file)) => {
                let end = format!("/{}", file.path);
                let all = search.markdown(store)?.iter();
                let files = all
                    .filter(|m| m.project.id == project.id)
                    .flat_map(|m| &m.files);
                let longer = files.filter(|f| f.path.ends_with(&end));
                Some(Plan {
                    longer: longer.map(|f| f.path.clone()).collect(),
                    named: NamedIn::of(search.folders, project),
                    is_own: own.as_ref() == Some(&project.id),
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
                let names = |path: &str| plan.named.names(&text, path, plan.is_own);
                names(&plan.path) && !plan.longer.iter().any(|p| names(p))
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

    /// One end of a pair, with its repository when the other end is in another one, `other`.
    fn end(
        &self,
        store: &mut Store,
        search: &mut PlanSearch<'_>,
        session: &SessionRow,
        other: &str,
        now: Millis,
    ) -> LinkEnd {
        let repository = self.of_session(session).filter(|r| r.id != other);
        LinkEnd {
            session: SessionId::new(&session.id),
            agent: session.agent.into(),
            title: shown_title(store, search, session, now),
            machine: None,
            person: None,
            repository: repository.cloned().map(repository_ref),
        }
    }

    /// An end on another machine, as the team's board names it. Its person only when that isn't
    /// the one signed in here, and its repository when the other end is in another one than
    /// `other`.
    fn end_elsewhere(&self, end: LinkEnd, mine: bool, other: &str) -> LinkEnd {
        let repository = end.repository.map(|r| self.here(r));
        LinkEnd {
            person: end.person.filter(|_| !mine),
            repository: repository.filter(|r| r.id.as_str() != other),
            ..end
        }
    }

    /// A repository as the server names it, by the id it has on this machine, when it is here.
    fn here(&self, there: RepositoryRef) -> RepositoryRef {
        let mut in_team = self.0.iter().filter(|r| r.home == Home::Team);
        let id = there.id.as_str();
        in_team
            .find(|r| r.team_repository_id.as_ref().unwrap_or(&r.id) == id)
            .map_or(there, |r| repository_ref(r.clone()))
    }

    /// A link that the team's boards list, for this reader.
    fn team_link(
        &self,
        store: &mut Store,
        search: &mut PlanSearch<'_>,
        l: TeamLinkRow,
        surface: Surface,
        now: Millis,
    ) -> SessionLink {
        let of = |s: &Option<SessionRow>, end: &LinkEnd| match (s, &end.repository) {
            (Some(s), _) => s.repository_id.clone(),
            (None, Some(r)) => self.here(r.clone()).id.to_string(),
            (None, None) => String::new(),
        };
        let from_in = of(&l.from, &l.view.from);
        let to_in = of(&l.to, &l.view.to);
        let mut end = |s: &Option<SessionRow>, end: LinkEnd, other: &str| match s {
            Some(s) => self.end(store, search, s, other, now),
            None => self.end_elsewhere(end, l.mine, other),
        };
        let from = end(&l.from, l.view.from, &to_in);
        let to = end(&l.to, l.view.to, &from_in);
        // What a session here stopped for is newer than the board.
        let (pause_reason, limit_resets_at) = match &l.from {
            Some(s) => (
                s.pause_reason.map(Into::into),
                s.limit_resets_at.map(Time::from),
            ),
            None => (l.view.pause_reason, l.view.limit_resets_at),
        };
        SessionLink {
            from,
            to,
            stopped_at: l.view.stopped_at,
            back_at: l.view.back_at,
            current: l.current,
            pause_reason: pause_reason.filter(|_| l.current),
            limit_resets_at: limit_resets_at.filter(|_| l.current),
            actions: actions(surface, l.mine),
        }
    }
}

/// What the reader may do with a link: only the person of its sessions takes it back.
fn actions(surface: Surface, mine: bool) -> Vec<ActionView> {
    action_views(session_link_actions(&Actor {
        surface,
        role: Some(Role::Member),
        is_holders_person: mine,
        is_sender: mine,
    }))
}

/// Every link this machine knows, the newest stop first: those of its own sessions, and those
/// the team's boards list, teammates' too.
pub fn links(
    store: &mut Store,
    search: &mut PlanSearch<'_>,
    surface: Surface,
    now: Millis,
) -> Result<Vec<SessionLink>, FilesError> {
    let repositories = Repositories(store.repositories(now)?);
    let mut links = Vec::new();
    for l in store.session_links(now)? {
        let limit = l.from.limit_resets_at.map(Time::from);
        links.push(SessionLink {
            from: repositories.end(store, search, &l.from, &l.to.repository_id, now),
            to: repositories.end(store, search, &l.to, &l.from.repository_id, now),
            stopped_at: l.from_at.into(),
            back_at: l.back_at.map(Into::into),
            current: l.current,
            pause_reason: l.from.pause_reason.filter(|_| l.current).map(Into::into),
            limit_resets_at: limit.filter(|_| l.current),
            // Both sessions are of this machine's person.
            actions: actions(surface, true),
        });
    }
    for l in store.team_links(now)? {
        links.push(repositories.team_link(store, search, l, surface, now));
    }
    links.sort_by_key(|l| Reverse(l.stopped_at));
    Ok(links)
}

/// The links and the suggestions, for the sessions summary and as the answer to a decision.
pub fn session_links(
    store: &mut Store,
    search: &mut PlanSearch<'_>,
    surface: Surface,
    now: Millis,
) -> Result<api::local::SessionLinks, FilesError> {
    let repositories = Repositories(store.repositories(now)?);
    let links = links(store, search, surface, now)?;
    let is_continued = |s: &SessionRow| {
        let mut current = links.iter().filter(|l| l.current);
        current.any(|l| l.from.session.as_str() == s.id)
    };
    let mut suggestions = Vec::new();
    let questions = store.settings(now)?.link_questions.and_then(|q| q.known());
    if questions.unwrap_or_default().asks() {
        for r in &repositories.0 {
            for s in store.open_sessions(&r.id, now)? {
                if link::may_ask(s.state, s.word, s.started_at, s.worked_at, now)
                    && !is_continued(&s)
                {
                    suggest(store, search, &repositories, s, now, &mut suggestions)?;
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
    search: &mut PlanSearch<'_>,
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
    let plans = worked_plans(store, search, &session, 1, None, now)?;
    let source = Source::of(store, search, session, plans.first())?;
    let mut found = 0;
    for other in others.iter().filter(|s| !dismissed.contains(&s.id)) {
        if let Some((reason, at)) = source.went_on_in(store, other, now)? {
            out.push(LinkSuggestion {
                from: SessionId::new(&source.session.id),
                stopped_at: source.session.worked_at.into(),
                to: repositories.end(store, search, other, &source.session.repository_id, now),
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

/// `local_session_links`: the sessions the person may link this one to, those on their other
/// machines too, the ones rondun would ask about first, then the nearest repository's, and in
/// each the one that worked last.
pub fn choices(
    store: &mut Store,
    folders: &platform::Folders,
    session: &str,
    now: Millis,
) -> Result<LinkChoices, FilesError> {
    let this = store.newest_session(session, now)?;
    let (went_on, came_from) = store.link_candidates(&this.id, now)?;
    let elsewhere = store.remote_candidates(&this.id, now)?;
    let mut picker = Picker {
        search: PlanSearch::new(folders),
        repositories: Repositories(store.repositories(now)?),
        in_team: false,
        titles: HashMap::new(),
        now,
    };
    picker.in_team = picker.repositories.in_team(store, &this, now)?;
    let plans = worked_plans(store, &mut picker.search, &this, PLANS, None, now)?;
    let source = Source::of(store, &mut picker.search, this.clone(), plans.first())?;
    let mut after = Vec::with_capacity(went_on.len());
    // Its plans at each earlier stop, by when it worked again: several sessions worked meanwhile.
    let mut plans_at: HashMap<i64, Vec<PlanFile>> = HashMap::new();
    for c in went_on {
        let reason = if may_have_a_reason(&c) {
            source.went_on_in(store, &c.other, now)?
        } else {
            None
        };
        // The plans of its present stop go with the whole answer.
        let then = match stop_of(c.stopped_at, c.back_at) {
            None => Vec::new(),
            Some(stop) => match plans_at.entry(stop.back_at.0) {
                Entry::Occupied(had) => had.get().clone(),
                Entry::Vacant(new) => {
                    let search = &mut picker.search;
                    let had = worked_plans(store, search, &this, PLANS, Some(stop), now)?;
                    new.insert(had).clone()
                }
            },
        };
        let near = c.near;
        after.push((near, picker.choice(store, &this, c, reason, then)?));
    }
    let mut before = Vec::with_capacity(came_from.len());
    for c in came_from {
        let stop = stop_of(c.stopped_at, c.back_at);
        let plans = worked_plans(store, &mut picker.search, &c.other, PLANS, stop, now)?;
        let reason = if may_have_a_reason(&c) {
            let source = Source::of(store, &mut picker.search, c.other.clone(), plans.first())?;
            source.went_on_in(store, &this, now)?
        } else {
            None
        };
        let near = c.near;
        before.push((near, picker.choice(store, &this, c, reason, plans)?));
    }
    for (list, found) in [(&mut after, elsewhere.0), (&mut before, elsewhere.1)] {
        let found = found.into_iter();
        list.extend(found.map(|c| (c.near, picker.choice_elsewhere(&this, c))));
    }
    Ok(LinkChoices {
        session: SessionId::new(&this.id),
        went_on: in_order(after),
        came_from: in_order(before),
        plans: picker.plans(plans),
    })
}

/// The ones with a reason first. Then the present stop's, the nearest repository first and in it
/// the one that worked last, and the earlier stops as they come.
fn in_order(mut choices: Vec<(Near, LinkChoice)>) -> Vec<LinkChoice> {
    choices.sort_by_key(|(near, c)| {
        let present = c.back_at.is_none().then_some((*near, Reverse(c.worked_at)));
        (c.reason.is_none(), c.back_at.is_some(), present)
    });
    choices.into_iter().map(|(_, c)| c).collect()
}

/// rondun asks only within one project, and only about where a session's work is now.
fn may_have_a_reason(c: &LinkCandidate) -> bool {
    c.near != Near::Elsewhere && c.back_at.is_none()
}

/// The earlier stop a link is of; `None` for the present one.
fn stop_of(stopped_at: Millis, back_at: Option<Millis>) -> Option<EarlierStop> {
    back_at.map(|back_at| EarlierStop {
        stopped_at,
        back_at,
    })
}

/// What every choice of one answer needs.
struct Picker<'a> {
    search: PlanSearch<'a>,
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
            other: self
                .repositories
                .end(store, &mut self.search, other, &this.repository_id, now),
            plans: self.plans(plans),
        })
    }

    /// A session on another of the person's machines: only what the team's board says of it.
    fn choice_elsewhere(&self, this: &SessionRow, c: RemoteCandidate) -> LinkChoice {
        let end = c.other.named();
        LinkChoice {
            stopped_at: c.stopped_at.into(),
            back_at: None,
            word: c.other.view.word,
            worked_at: c.other.worked_at.into(),
            folder: None,
            reason: None,
            in_team: true,
            other: self
                .repositories
                .end_elsewhere(end, true, &this.repository_id),
            plans: Vec::new(),
        }
    }

    fn plans(&mut self, plans: Vec<PlanFile>) -> Vec<LinkPlan> {
        let plan = |(project, file): PlanFile| {
            let title = self.titles.entry(file.id.clone()).or_insert_with(|| {
                let text = read_plan_markdown(self.search.folders, &project, &file);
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
    let stopped_at = Millis(decision.stopped_at.0);
    let back_at = decision.back_at.map(|t| Millis(t.0));
    let mut search = PlanSearch::new(folders);
    let mut plans = Vec::new();
    if state == LinkState::Linked {
        match store.newest_session(decision.from.as_str(), now) {
            Ok(from) => {
                let stop = stop_of(stopped_at, back_at);
                plans = worked_plans(store, &mut search, &from, PLANS, stop, now)?;
            }
            // One of another machine: its plans are there.
            Err(e) if e.code() == Some(Code::NotFound) => {}
            Err(e) => return Err(e.into()),
        }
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
        stopped_at,
        back_at,
        state,
        plan: chosen.map(|id| id.as_str()),
        first_plan: plans.first().map(|(_, f)| f.id.as_str()),
    };
    store.decide_link(&said, now)?;
    session_links(store, &mut search, surface, now)
}
