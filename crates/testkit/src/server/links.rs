//! Links between sessions (`session_link`, `Board.links`), with the rules of
//! `rules::session_link`: what the person said last about a pair stands, one stop has one link,
//! and both sessions are the caller's own.

use super::*;
use rules::actions::{Actor, Surface, session_link_actions};
use rules::session_link::{self as link, LinkState};
use std::cmp::Reverse;

#[derive(Default)]
pub(super) struct Links {
    /// Set by [`FakeServer::set_links`]: an older server, which knows no links.
    pub(super) off: bool,
    kept: Vec<Link>,
}

/// What a person said last about a pair, at one stop of `from`.
#[derive(Clone, PartialEq)]
struct Link {
    from: SessionId,
    to: SessionId,
    stopped_at: Millis,
    to_worked_at: Millis,
    back_at: Option<Millis>,
    plan: Option<ProjectFileId>,
    state: LinkState,
    said_at: Millis,
}

impl FakeServer {
    /// `false`: from now on it answers as a server from before links: `session_link` is an
    /// unknown route, and a board has neither links nor the last work of a session.
    pub fn set_links(&self, on: bool) {
        self.with(|w| w.links.off = !on);
    }

    /// Every link that says `linked`, as `(from, to)`, in the order they were first said.
    pub fn linked(&self) -> Vec<(SessionId, SessionId)> {
        self.with(|w| {
            let linked = w.links.kept.iter();
            linked
                .filter(|l| l.state == LinkState::Linked)
                .map(|l| (l.from.clone(), l.to.clone()))
                .collect()
        })
    }

    /// The plan that went along with a link.
    pub fn linked_plan(&self, from: &SessionId, to: &SessionId) -> Option<ProjectFileId> {
        self.with(|w| {
            let mut kept = w.links.kept.iter();
            kept.find(|l| &l.from == from && &l.to == to)?.plan.clone()
        })
    }
}

impl World {
    fn same_conversation(&self, a: &SessionId, b: &SessionId) -> bool {
        let key = |id| {
            let s: &Session = self.sessions.get(id)?;
            Some((&s.repository, s.agent, &s.machine, &s.external_id))
        };
        a == b || (key(a).is_some() && key(a) == key(b))
    }

    /// Whether a takeover continued this session, before or after it ended.
    fn was_taken_over(&self, id: &SessionId) -> bool {
        let accepted = |t: &Takeover| {
            &t.from_session == id
                && matches!(t.state, TakeoverState::Accepted | TakeoverState::Confirmed)
        };
        self.sessions[id].state == SessionState::TakenOver || self.takeovers.values().any(accepted)
    }

    /// The newest session of a conversation: the last one before a takeover continued it.
    fn newest_of(&self, id: &SessionId) -> SessionId {
        let of = |id: &SessionId| self.sessions[id].generation;
        let mut later: Vec<&SessionId> = self
            .sessions
            .keys()
            .filter(|o| self.same_conversation(o, id) && of(o) >= of(id))
            .collect();
        later.sort_by_key(|o| of(o));
        let last = later.iter().find(|o| self.was_taken_over(o));
        (*last.or(later.last()).expect("the session itself")).clone()
    }

    /// A session's last work, for a reader who may link it: their own, the newest of its
    /// conversation, and not a subagent's.
    pub(super) fn worked_at(&self, id: &SessionId, reader: &UserId) -> Option<Millis> {
        let s = &self.sessions[id];
        let later = |(o, other): (&SessionId, &Session)| {
            other.generation > s.generation && self.same_conversation(o, id)
        };
        let may =
            !self.links.off && &s.user == reader && !s.is_child && !self.sessions.iter().any(later);
        s.worked_at.filter(|_| may)
    }

    fn link_end<'a>(&'a self, id: &'a SessionId, agent: Agent) -> link::End<'a> {
        let s = self.sessions.get(id);
        link::End {
            session: id.as_str(),
            machine: s.map_or("", |s| s.machine.as_str()),
            agent: s.map_or(agent, |s| s.agent),
            conversation: s.map_or("", |s| &s.external_id),
            is_child: s.is_some_and(|s| s.is_child),
            mark: 0,
        }
    }

    /// The links of a repository's board, for this reader; `None` from an older server.
    pub(super) fn board_links(
        &self,
        repo: &RepositoryId,
        reader: &UserId,
        surface: Surface,
        now: Millis,
    ) -> Option<Vec<TeamLink>> {
        if self.links.off {
            return None;
        }
        let mut kept: Vec<&Link> = self.links.kept.iter().collect();
        kept.sort_by_key(|l| (Reverse(l.said_at), l.state != LinkState::Linked));
        let mut out: Vec<TeamLink> = Vec::new();
        for l in kept {
            // The other session may still be on its way.
            if !self.sessions.contains_key(&l.to) {
                continue;
            }
            let (from, to) = (self.newest_of(&l.from), self.newest_of(&l.to));
            let (f, t) = (&self.sessions[&from], &self.sessions[&to]);
            let team = |s: &Session| self.repositories[&s.repository].team.clone();
            let role = self.role(&team(f), reader);
            let linked = l.state == LinkState::Linked;
            let is_here = &f.repository == repo || &t.repository == repo;
            let sees_both = role.is_some() && self.role(&team(t), reader).is_some();
            let is_listed =
                (now - link::LISTED_FOR).0 < l.said_at.0 || (linked && f.state.is_open());
            let may_pair =
                link::may_pair(&self.link_end(&from, f.agent), &self.link_end(&to, t.agent));
            let twice = out.iter().any(|o| {
                o.link.from.session == from
                    && o.link.to.session == to
                    && o.link.stopped_at == l.stopped_at.into()
            });
            if !is_here
                || !sees_both
                || !is_listed
                || f.user != t.user
                || !(linked || &f.user == reader)
                || may_pair.is_err()
                || twice
            {
                continue;
            }
            let worked_at = f.worked_at.max(l.back_at).unwrap_or(l.stopped_at);
            let current = linked
                && link::is_current(self.was_taken_over(&from), worked_at.0, l.to_worked_at.0);
            let end = |id: &SessionId, s: &Session| LinkEnd {
                session: id.clone(),
                agent: s.agent.into(),
                title: s.title.clone(),
                machine: Some(MachineRef {
                    id: s.machine.clone(),
                    name: self.machines[&s.machine].name.clone(),
                }),
                person: Some(self.person(&s.user)),
                repository: Some(self.repository_ref(&s.repository)),
            };
            out.push(TeamLink {
                link: SessionLink {
                    from: end(&from, f),
                    to: end(&to, t),
                    stopped_at: l.stopped_at.into(),
                    back_at: l.back_at.map(Into::into),
                    current,
                    pause_reason: f.pause_reason.filter(|_| current).map(Into::into),
                    limit_resets_at: None,
                    actions: action_views(session_link_actions(&Actor {
                        surface,
                        role,
                        is_holders_person: &f.user == reader,
                        is_sender: false,
                    })),
                },
                state: l.state.into(),
                to_worked_at: l.to_worked_at.into(),
                said_at: l.said_at.into(),
            });
        }
        Some(out)
    }
}

/// `PUT …/sessions/{session}/links/{to}`. The other session may be unknown: the outbox of its
/// repository sends it, maybe later.
pub(super) fn session_link(
    w: &mut World,
    caller: &Caller,
    (team, repo): (&TeamId, &RepositoryId),
    (from, to): (SessionId, SessionId),
    surface: Surface,
    req: SessionLinkPut,
    now: Millis,
) -> Answer {
    let source = w.sessions.get(&from).filter(|s| &s.repository == repo);
    let (Some(source), false) = (source, w.links.off) else {
        return refusal(Refusal::new(Code::NotFound));
    };
    let other = w.sessions.get(&to);
    let mine = |s: &Session| s.user == caller.user;
    let verdict = session_link_actions(&Actor {
        surface,
        role: w.role(team, &caller.user),
        is_holders_person: mine(source) && other.is_none_or(mine),
        is_sender: false,
    });
    if let Some(reason) = verdict.into_iter().find_map(|a| a.reason) {
        return refusal(Refusal::with_message(Code::NotAllowed, reason));
    }
    let ends = (
        w.link_end(&from, source.agent),
        w.link_end(&to, source.agent),
    );
    if let Err(r) = link::may_pair(&ends.0, &ends.1) {
        return refusal(r);
    }
    let there = other.map(|s| s.repository.clone());
    let answer = |state: LinkState| {
        let answer = SessionLinkAnswer {
            server_time: now.into(),
            state: state.into(),
        };
        (200, json(&answer))
    };

    let stopped_at = Millis::from(req.stopped_at);
    let of_the_stop: Vec<usize> = (0..w.links.kept.len())
        .filter(|n| {
            let l = &w.links.kept[*n];
            l.stopped_at == stopped_at && w.same_conversation(&l.from, &from)
        })
        .collect();
    let is_pair = |n: &&usize| w.same_conversation(&w.links.kept[**n].to, &to);
    let pair = of_the_stop.iter().find(is_pair).copied();
    let replaced = of_the_stop
        .iter()
        .copied()
        .find(|n| Some(*n) != pair && w.links.kept[*n].state == LinkState::Linked);
    let kept = pair.map(|n| &w.links.kept[n]);
    let mut state = req.state.0;
    let mut said_at = req.said_at.map_or(now, |t| Millis::from(t).min(now));
    if state == LinkState::Dismissed && kept.is_none() {
        return answer(state);
    }
    if !link::said_wins(kept.map(|l| l.said_at), said_at) {
        return answer(kept.map_or(state, |l| l.state));
    }
    let other = replaced.filter(|_| state == LinkState::Linked);
    let newer = other.map(|n| w.links.kept[n].said_at);
    if let Some(since) = newer.filter(|_| !link::said_wins(newer, said_at)) {
        // It arrived late: the newer link of the stop stands.
        (state, said_at) = (LinkState::Dismissed, since);
    }
    let new = match pair.map(|n| &w.links.kept[n]) {
        // Taking a link back changes nothing else of it.
        Some(kept) if req.state.0 == LinkState::Dismissed => Link {
            state,
            said_at,
            ..kept.clone()
        },
        _ => Link {
            from: from.clone(),
            to: to.clone(),
            stopped_at,
            to_worked_at: Millis::from(req.to_worked_at).min(now),
            back_at: req.back_at.map(Into::into),
            plan: req.plan,
            state,
            said_at,
        },
    };
    match pair {
        Some(n) if w.links.kept[n] == new => return answer(state),
        Some(n) => w.links.kept[n] = new,
        None => w.links.kept.push(new),
    }
    if let Some(n) = other.filter(|_| state == LinkState::Linked) {
        let other = &mut w.links.kept[n];
        (other.state, other.said_at) = (LinkState::Dismissed, said_at);
        let id = other.to.clone();
        if let Some(repo) = w.sessions.get(&id).map(|s| s.repository.clone()) {
            w.event(&repo, api::feed::FeedKind::Session, id.as_str(), now);
        }
    }
    w.event(repo, api::feed::FeedKind::Session, from.as_str(), now);
    if let Some(there) = there {
        w.event(&there, api::feed::FeedKind::Session, to.as_str(), now);
    }
    answer(state)
}
