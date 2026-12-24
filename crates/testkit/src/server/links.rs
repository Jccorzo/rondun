//! Links between sessions (`session_link`, `Board.links`), with the rules of
//! `rules::session_link`: what the person said last about a pair stands, one stop has one link,
//! and both sessions are the caller's own.

use super::*;
use rules::actions::{Actor, Surface, session_link_actions};
use rules::session_link::{self as link, LinkState};
use std::cmp::Reverse;
use std::collections::BTreeSet;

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

impl Link {
    /// Whether the two are links of one stop of their source, which last worked at `worked_at`:
    /// two machines may know a stop by two times. Those of the stop it is at now name later work
    /// than its last; those of an earlier one overlap.
    fn same_stop(&self, other: &Link, worked_at: Option<Millis>) -> bool {
        let is_present = |l: &Link| {
            l.back_at.is_none()
                && worked_at.is_some_and(|at| link::is_current(false, at.0, l.to_worked_at.0))
        };
        self.stopped_at == other.stopped_at
            || match (is_present(self), is_present(other)) {
                (true, true) => true,
                (false, false) => {
                    self.stopped_at < other.to_worked_at && other.stopped_at < self.to_worked_at
                }
                _ => false,
            }
    }
}

impl FakeServer {
    /// `false`: from now on it answers as a server from before links: `session_link` is an
    /// unknown route, a board has neither links nor the last work of a session, and the week's
    /// counts have no number of them.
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

    /// Whether two sessions are of one conversation, and no takeover continued it in another
    /// session between them.
    fn same_run(&self, a: &SessionId, b: &SessionId) -> bool {
        let of = |id: &SessionId| self.sessions.get(id).map_or(0, |s| s.generation);
        let between = of(a).min(of(b))..of(a).max(of(b));
        let mut sessions = self.sessions.keys();
        self.same_conversation(a, b)
            && !sessions.any(|o| {
                between.contains(&of(o)) && self.same_conversation(o, a) && self.was_taken_over(o)
            })
    }

    /// Whether a takeover continued this session, before or after it ended.
    fn was_taken_over(&self, id: &SessionId) -> bool {
        let accepted = |t: &Takeover| {
            &t.from_session == id
                && matches!(t.state, TakeoverState::Accepted | TakeoverState::Confirmed)
        };
        self.sessions[id].state == SessionState::TakenOver || self.takeovers.values().any(accepted)
    }

    /// The newest session of a run.
    fn newest_of(&self, id: &SessionId) -> SessionId {
        let run = self.sessions.keys().filter(|o| self.same_run(o, id));
        let newest = run.max_by_key(|o| self.sessions[*o].generation);
        newest.expect("the session itself").clone()
    }

    /// When the run of its newest session `id` last worked. The server has no work time of one
    /// that a join carried or that was only opened: it worked at least as late as any link says.
    fn last_work(&self, id: &SessionId) -> Option<Millis> {
        let said = || {
            let links = self.links.kept.iter();
            links.flat_map(|l| [(&l.from, l.stopped_at), (&l.to, l.to_worked_at)])
        };
        let of_the_run = |(end, at): (&SessionId, Millis)| self.same_run(end, id).then_some(at);
        let known = self.sessions[id].worked_at;
        known.or_else(|| said().filter_map(of_the_run).max())
    }

    /// Tells the boards of other repositories that a session changed in a way that shows in its
    /// links with their sessions. `worked`: it only worked, last before at the first time and now
    /// at the second, which matters to a link once, when it passes the work the link names.
    pub(super) fn tell_other_boards(
        &mut self,
        id: &SessionId,
        worked: Option<(Option<Millis>, Millis)>,
        now: Millis,
    ) {
        let s = &self.sessions[id];
        let mut told = BTreeSet::new();
        for l in &self.links.kept {
            let passes = l.state == LinkState::Linked
                && worked.is_some_and(|(before, now)| {
                    l.to_worked_at <= now && before.is_none_or(|before| before < l.to_worked_at)
                });
            for (end, other, is_source) in [(&l.from, &l.to, true), (&l.to, &l.from, false)] {
                let Some(o) = self.sessions.get(other) else {
                    continue;
                };
                if (worked.is_none() || (is_source && passes))
                    && o.repository != s.repository
                    && self.same_run(end, id)
                    && self
                        .role(&self.repositories[&o.repository].team, &s.user)
                        .is_some()
                {
                    told.insert((o.repository.clone(), other.clone()));
                }
            }
        }
        for (repo, other) in told {
            self.event(&repo, api::feed::FeedKind::Session, other.as_str(), now);
        }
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
            let sees_both = role.is_some()
                && self.role(&team(t), reader).is_some()
                && ![&from, &to].iter().any(|s| self.is_hidden(s, reader));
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
            let worked_at = self.last_work(&from).unwrap_or(l.stopped_at);
            let current = linked
                && l.back_at.is_none()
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

    let run = w.sessions.iter().filter(|(id, _)| w.same_run(id, &from));
    let worked_at = run.filter_map(|(_, s)| s.worked_at).max();
    let mut new = Link {
        from: from.clone(),
        to: to.clone(),
        stopped_at: req.stopped_at.into(),
        to_worked_at: Millis::from(req.to_worked_at).min(now),
        back_at: req.back_at.map(Into::into),
        plan: req.plan,
        state: req.state.0,
        said_at: req.said_at.map_or(now, |t| Millis::from(t).min(now)),
    };
    // What was said of this pair, and the other links of the stop.
    let kept = w.links.kept.iter().enumerate();
    let mut kept: Vec<(usize, &Link)> = kept.filter(|(_, l)| w.same_run(&l.from, &from)).collect();
    kept.sort_by_key(|(_, l)| (Reverse(l.said_at), l.state != LinkState::Linked));
    let is_pair = |l: &Link| l.stopped_at == new.stopped_at && w.same_run(&l.to, &to);
    let pair = kept.iter().find(|(_, l)| is_pair(l)).copied();
    let linked: Vec<(usize, Millis)> = kept
        .iter()
        .filter(|(n, l)| {
            Some(*n) != pair.map(|(n, _)| n)
                && l.state == LinkState::Linked
                && l.same_stop(&new, worked_at)
        })
        .map(|(n, l)| (*n, l.said_at))
        .collect();
    if req.state.0 == LinkState::Dismissed && pair.is_none() {
        return answer(LinkState::Dismissed);
    }
    if let Some((_, l)) = pair {
        if !link::said_wins(Some(l.said_at), new.said_at) {
            return answer(l.state);
        }
        new = match req.state.0 {
            // Taking a link back changes nothing else of it.
            LinkState::Dismissed => Link {
                state: new.state,
                said_at: new.said_at,
                ..l.clone()
            },
            LinkState::Linked => Link {
                from: l.from.clone(),
                to: l.to.clone(),
                ..new
            },
        };
    }
    let newer = linked.iter().map(|(_, at)| *at).max();
    if new.state == LinkState::Linked && !link::said_wins(newer, new.said_at) {
        // It arrived late: the newer link of the stop stands.
        new.state = LinkState::Dismissed;
        new.said_at = newer.expect("a newer link");
    }
    let (state, said_at) = (new.state, new.said_at);
    let (stopped_at, to_worked_at) = (new.stopped_at, new.to_worked_at);
    match pair.map(|(n, _)| n) {
        Some(n) if w.links.kept[n] == new => return answer(state),
        Some(n) => w.links.kept[n] = new,
        None => w.links.kept.push(new),
    }
    for (n, _) in linked {
        if state == LinkState::Linked {
            let other = &mut w.links.kept[n];
            (other.state, other.said_at) = (LinkState::Dismissed, said_at);
            let id = other.to.clone();
            if let Some(repo) = w.sessions.get(&id).map(|s| s.repository.clone()) {
                w.event(&repo, api::feed::FeedKind::Session, id.as_str(), now);
            }
        }
    }
    w.event(repo, api::feed::FeedKind::Session, from.as_str(), now);
    w.tell_other_boards(&from, Some((worked_at, stopped_at)), now);
    if let Some(there) = there {
        w.event(&there, api::feed::FeedKind::Session, to.as_str(), now);
        w.tell_other_boards(&to, Some((None, to_worked_at)), now);
    }
    answer(state)
}
