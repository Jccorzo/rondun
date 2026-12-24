//! Links between sessions on the local socket (`rules::session_link`): the ones the person made,
//! the sessions rondun asks about, and the sessions the person may choose from. A link is
//! history: nothing here starts or stops a tool, or moves a claim.

use super::FilesError;
use super::views::{NamedIn, find_worked_plan, normalize_slashes, shown_title};
use api::local::{LinkChoice, LinkChoices, LinkDecision, LinkEnd, LinkSuggestion, SessionLink};
use api::{SessionId, Time};
use rules::actions::Surface;
use rules::session_link::{self as link, After, LinkReason, LinkState};
use rules::{Code, Millis, Refusal};
use std::path::{Path, PathBuf};
use store::{SessionRow, Store};

/// The sessions named to the person for one that stopped. They choose among more in the picker.
const SUGGESTIONS: usize = 5;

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
        now: Millis,
    ) -> Result<Source, FilesError> {
        let own = store.project_of(&session.repository_id)?.map(|p| p.id);
        let plan = match find_worked_plan(store, folders, &session, now)? {
            Some((project, file)) => {
                let end = format!("/{}", file.path);
                Some(Plan {
                    named: NamedIn::of(folders, &project, own.as_deref()),
                    longer: store
                        .files(&project.id)?
                        .into_iter()
                        .filter(|f| f.path.ends_with(&end))
                        .map(|f| f.path)
                        .collect(),
                    project: project.id,
                    path: file.path,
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

    /// Why `other` looks like the one that went on with this session's work, and when it did
    /// what says so.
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
        if let (Some(this), Some(other)) = (&self.folder, folder(store, other)?) {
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

fn end(
    store: &mut Store,
    folders: &platform::Folders,
    session: &SessionRow,
    now: Millis,
) -> LinkEnd {
    LinkEnd {
        session: SessionId::new(&session.id),
        agent: session.agent.into(),
        title: shown_title(store, folders, session, now),
        machine: None,
        person: None,
        repository: None,
    }
}

/// The links and the suggestions, for the sessions summary and as the answer to a decision.
pub fn session_links(
    store: &mut Store,
    folders: &platform::Folders,
    now: Millis,
) -> Result<api::local::SessionLinks, FilesError> {
    let mut links = Vec::new();
    let mut continued = Vec::new();
    for l in store.session_links(now)? {
        if l.current {
            continued.push(l.from.id.clone());
        }
        let limit = l.from.limit_resets_at.map(Time::from);
        links.push(SessionLink {
            from: end(store, folders, &l.from, now),
            to: end(store, folders, &l.to, now),
            stopped_at: l.from_at.into(),
            back_at: None,
            current: l.current,
            pause_reason: l.from.pause_reason.filter(|_| l.current).map(Into::into),
            limit_resets_at: limit.filter(|_| l.current),
            actions: Vec::new(),
        });
    }
    let mut suggestions = Vec::new();
    for repository in store.repositories(now)? {
        for s in store.open_sessions(&repository.id, now)? {
            if link::may_ask(s.state, s.word, s.started_at, s.worked_at, now)
                && !continued.contains(&s.id)
            {
                suggest(store, folders, s, now, &mut suggestions)?;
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
    session: SessionRow,
    now: Millis,
    out: &mut Vec<LinkSuggestion>,
) -> Result<(), FilesError> {
    let others = store.worked_after(&session, session.worked_at + link::SUGGEST_WITHIN, now)?;
    if others.is_empty() {
        return Ok(());
    }
    let dismissed = store.dismissed_links(&session)?;
    let source = Source::of(store, folders, session, now)?;
    let mut found = 0;
    for other in others.iter().filter(|s| !dismissed.contains(&s.id)) {
        if let Some((reason, at)) = source.went_on_in(store, other, now)? {
            out.push(LinkSuggestion {
                from: SessionId::new(&source.session.id),
                stopped_at: source.session.worked_at.into(),
                to: end(store, folders, other, now),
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
/// ask about first, then the one that worked last.
pub fn choices(
    store: &mut Store,
    folders: &platform::Folders,
    session: &str,
    now: Millis,
) -> Result<LinkChoices, FilesError> {
    let this = store.newest_session(session, now)?;
    let (went_on, came_from) = store.link_candidates(&this.id, now)?;
    let source = Source::of(store, folders, this.clone(), now)?;
    let mut after = Vec::with_capacity(went_on.len());
    for other in went_on {
        let reason = source.went_on_in(store, &other, now)?;
        after.push(choice(store, folders, other, this.worked_at, reason, now)?);
    }
    let mut before = Vec::with_capacity(came_from.len());
    for other in came_from {
        let stopped_at = other.worked_at;
        let source = Source::of(store, folders, other, now)?;
        let reason = source.went_on_in(store, &this, now)?;
        before.push(choice(
            store,
            folders,
            source.session,
            stopped_at,
            reason,
            now,
        )?);
    }
    // The store gives them by their last work; the ones with a reason go first.
    after.sort_by_key(|c| c.reason.is_none());
    before.sort_by_key(|c| c.reason.is_none());
    Ok(LinkChoices {
        session: SessionId::new(&this.id),
        went_on: after,
        came_from: before,
        plans: Vec::new(),
    })
}

fn choice(
    store: &mut Store,
    folders: &platform::Folders,
    other: SessionRow,
    stopped_at: Millis,
    reason: Option<(LinkReason, Millis)>,
    now: Millis,
) -> Result<LinkChoice, FilesError> {
    Ok(LinkChoice {
        other: end(store, folders, &other, now),
        stopped_at: stopped_at.into(),
        back_at: None,
        word: other.word.into(),
        worked_at: other.worked_at.into(),
        folder: store.session_folder(&other)?,
        reason: reason.map(|(r, _)| r.into()),
        in_team: false,
        plans: Vec::new(),
    })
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
    let plan = if decision.decision.0 == LinkState::Linked {
        let from = store.newest_session(decision.from.as_str(), now)?;
        find_worked_plan(store, folders, &from, now)?.map(|(_, file)| file.id)
    } else {
        None
    };
    store.decide_link(
        decision.from.as_str(),
        decision.to.as_str(),
        Millis(decision.stopped_at.0),
        decision.decision.0,
        plan.as_deref(),
        now,
    )?;
    session_links(store, folders, now)
}
