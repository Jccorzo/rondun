//! Links between sessions on the local socket (`rules::session_link`): the ones the person made,
//! the sessions rondun asks about, and the sessions the person may choose from. A link is
//! history: nothing here starts or stops a tool, or moves a claim.
//!
//! What each answer needs from the store is read first. What it returns then looks at the disk (the
//! plans whose headings are titles, the checkouts' folders), and is called without the store: a
//! file that doesn't open keeps nobody else waiting.

use super::FilesError;
use super::views::{NamedIn, ShownTitle, find_worked_plan, normalize_slashes, shown_title};
use api::local::{LinkChoice, LinkChoices, LinkDecision, LinkEnd, LinkSuggestion, SessionLink};
use api::{SessionId, Time};
use rules::actions::Surface;
use rules::session::{Agent, SessionWord};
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
    folder: Option<String>,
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
            folder: store.session_folder(&session)?,
            session,
            plan,
        })
    }

    /// What `other` did after this session stopped; `None` when nothing of it says that it went on
    /// with this one's work.
    fn went_on_in(
        &self,
        store: &mut Store,
        other: &SessionRow,
        now: Millis,
    ) -> Result<Option<Did>, FilesError> {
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
        Ok(Some(Did {
            stopped_at: self.session.worked_at,
            folders: self.folder.clone().zip(store.session_folder(other)?),
            after,
        }))
    }
}

/// What another session did after one stopped, as far as the store knows it.
struct Did {
    stopped_at: Millis,
    after: After,
    /// The folder of each, when both are known.
    folders: Option<(String, String)>,
}

impl Did {
    /// Why it looks like the one that went on with the work, and when it did what says so. Looks at
    /// both folders, so it is called without the store.
    fn reason(mut self) -> Option<(LinkReason, Millis)> {
        if let Some((this, other)) = &self.folders {
            self.after.same_folder = Some(on_disk(this) == on_disk(other));
        }
        link::suggest(self.stopped_at, &self.after)
    }
}

/// A folder with its links followed: two tools may name one folder in two ways.
fn on_disk(folder: &str) -> PathBuf {
    let path = Path::new(folder);
    platform::canonical_path(path).unwrap_or_else(|_| path.to_path_buf())
}

/// One end of a link, its title still to be read ([`End::read`]).
struct End {
    session: SessionId,
    agent: Agent,
    title: ShownTitle,
}

impl End {
    fn read(self, folders: &platform::Folders) -> LinkEnd {
        LinkEnd {
            session: self.session,
            agent: self.agent.into(),
            title: self.title.read(folders),
        }
    }
}

fn end(store: &mut Store, folders: &platform::Folders, session: &SessionRow, now: Millis) -> End {
    End {
        session: SessionId::new(&session.id),
        agent: session.agent,
        title: shown_title(store, folders, session, now),
    }
}

/// The links and the suggestions, for the sessions summary and as the answer to a decision.
pub fn session_links(
    store: &mut Store,
    folders: &platform::Folders,
    now: Millis,
) -> Result<impl FnOnce(&platform::Folders) -> api::local::SessionLinks + use<>, FilesError> {
    let mut links = Vec::new();
    let mut continued = Vec::new();
    for l in store.session_links(now)? {
        if l.current {
            continued.push(l.from.id.clone());
        }
        let ends = [&l.from, &l.to].map(|s| end(store, folders, s, now));
        links.push((l, ends));
    }
    let mut asked = Vec::new();
    for repository in store.repositories(now)? {
        for s in store.open_sessions(&repository.id, now)? {
            if link::may_ask(s.state, s.word, s.started_at, s.worked_at, now)
                && !continued.contains(&s.id)
            {
                asked.push(ask_about(store, folders, s, now)?);
            }
        }
    }
    let machine = api::MachineId::new(store.this_machine(now)?);
    Ok(move |folders: &platform::Folders| {
        let read = |(l, [from, to]): (store::LinkRow, [End; 2])| {
            let limit = l.from.limit_resets_at.map(Time::from);
            SessionLink {
                from: from.read(folders),
                to: to.read(folders),
                stopped_at: l.from_at.into(),
                current: l.current,
                pause_reason: l.from.pause_reason.filter(|_| l.current).map(Into::into),
                limit_resets_at: limit.filter(|_| l.current),
            }
        };
        api::local::SessionLinks {
            machine,
            links: links.into_iter().map(read).collect(),
            suggestions: asked.into_iter().flat_map(|a| a.read(folders)).collect(),
        }
    })
}

/// A session that rondun may ask about, and the others that may have gone on with its work.
struct Asked {
    session: SessionId,
    stopped_at: Millis,
    others: Vec<(End, Did)>,
}

/// What the store says of where the work of `session` went.
fn ask_about(
    store: &mut Store,
    folders: &platform::Folders,
    session: SessionRow,
    now: Millis,
) -> Result<Asked, FilesError> {
    let mut asked = Asked {
        session: SessionId::new(&session.id),
        stopped_at: session.worked_at,
        others: Vec::new(),
    };
    let others = store.worked_after(&session, session.worked_at + link::SUGGEST_WITHIN, now)?;
    if others.is_empty() {
        return Ok(asked);
    }
    let dismissed = store.dismissed_links(&session)?;
    let source = Source::of(store, folders, session, now)?;
    for other in others.iter().filter(|s| !dismissed.contains(&s.id)) {
        if let Some(did) = source.went_on_in(store, other, now)? {
            let other = end(store, folders, other, now);
            asked.others.push((other, did));
        }
    }
    Ok(asked)
}

impl Asked {
    /// The ones that look like they went on with it.
    fn read(self, folders: &platform::Folders) -> Vec<LinkSuggestion> {
        let suggest = |(other, did): (End, Did)| {
            let (reason, at) = did.reason()?;
            Some(LinkSuggestion {
                from: self.session.clone(),
                stopped_at: self.stopped_at.into(),
                to: other.read(folders),
                reason: reason.into(),
                at: at.into(),
            })
        };
        let others = self.others.into_iter().filter_map(suggest);
        others.take(SUGGESTIONS).collect()
    }
}

/// `local_session_links`: the sessions the person may link this one to, the ones rondun would
/// ask about first, then the one that worked last.
pub fn choices(
    store: &mut Store,
    folders: &platform::Folders,
    session: &str,
    now: Millis,
) -> Result<impl FnOnce(&platform::Folders) -> LinkChoices + use<>, FilesError> {
    let this = store.newest_session(session, now)?;
    let (went_on, came_from) = store.link_candidates(&this.id, now)?;
    let source = Source::of(store, folders, this.clone(), now)?;
    let mut after = Vec::with_capacity(went_on.len());
    for other in went_on {
        let did = source.went_on_in(store, &other, now)?;
        after.push(Choice::of(store, folders, other, this.worked_at, did, now)?);
    }
    let mut before = Vec::with_capacity(came_from.len());
    for other in came_from {
        let source = Source::of(store, folders, other.clone(), now)?;
        let did = source.went_on_in(store, &this, now)?;
        let stopped_at = other.worked_at;
        before.push(Choice::of(store, folders, other, stopped_at, did, now)?);
    }
    Ok(move |folders: &platform::Folders| {
        // The store gives them by their last work; the ones with a reason go first.
        let read = |choices: Vec<Choice>| {
            let mut read: Vec<LinkChoice> = choices.into_iter().map(|c| c.read(folders)).collect();
            read.sort_by_key(|c| c.reason.is_none());
            read
        };
        LinkChoices {
            session: SessionId::new(&this.id),
            went_on: read(after),
            came_from: read(before),
        }
    })
}

/// A session the person may choose, as the store has it.
struct Choice {
    other: End,
    stopped_at: Millis,
    word: SessionWord,
    worked_at: Millis,
    folder: Option<String>,
    did: Option<Did>,
}

impl Choice {
    fn of(
        store: &mut Store,
        folders: &platform::Folders,
        other: SessionRow,
        stopped_at: Millis,
        did: Option<Did>,
        now: Millis,
    ) -> Result<Choice, FilesError> {
        Ok(Choice {
            other: end(store, folders, &other, now),
            stopped_at,
            word: other.word,
            worked_at: other.worked_at,
            folder: store.session_folder(&other)?,
            did,
        })
    }

    fn read(self, folders: &platform::Folders) -> LinkChoice {
        LinkChoice {
            other: self.other.read(folders),
            stopped_at: self.stopped_at.into(),
            word: self.word.into(),
            worked_at: self.worked_at.into(),
            folder: self.folder,
            reason: self.did.and_then(Did::reason).map(|(r, _)| r.into()),
        }
    }
}

/// `local_link_decide`: keeps what the person said about a pair. Only a person says it.
pub fn decide(
    store: &mut Store,
    folders: &platform::Folders,
    decision: &LinkDecision,
    surface: Surface,
    now: Millis,
) -> Result<impl FnOnce(&platform::Folders) -> api::local::SessionLinks + use<>, FilesError> {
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
