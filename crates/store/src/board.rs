//! The board (`GET /board`, `rondun board`): who is on what, in the same JSON as the server
//! (`api::requests::Board`). Words and actions come from the views and `rules::actions`; nothing
//! here decides a state.

use crate::items::{self, ItemRow};
use crate::sessions::{self, SessionRow};
use crate::{Result, Store, repositories};
use api::requests::Board;
use api::views::{Counts, HolderView, ItemView, RepositoryRef, SessionView, TouchView};
use api::{ItemId, MachineId, MachineRef, SessionHandle, SessionId};
use rules::actions::{Actor, Surface};
use rules::item::ItemStatus;
use rules::people::Role;
use rules::repository::Home;
use rules::session::{SessionState, SessionWord};
use rules::{ClosedList, Millis};
use rusqlite::params;

/// Closed sessions kept on a local board so History shows recent finished work (14 days).
const HISTORY_WINDOW: Millis = Millis(14 * 24 * 60 * 60 * 1000);
const HISTORY_LIMIT: i64 = 200;

/// The one person of a repository whose home is this machine is its owner (`rules::actions`).
fn local_actor(surface: Surface) -> Actor {
    Actor {
        surface,
        role: Some(Role::Owner),
        is_holders_person: true,
        is_sender: true,
    }
}

fn session_view(
    s: &SessionRow,
    machine_name: &str,
    item: Option<String>,
    touched: Vec<(String, Millis)>,
    actor: &Actor,
) -> SessionView {
    SessionView {
        id: SessionId::new(&s.id),
        handle: SessionHandle::new(&s.handle),
        agent: s.agent.into(),
        person: None,
        machine: MachineRef {
            id: MachineId::new(&s.machine_id),
            name: machine_name.to_owned(),
        },
        word: s.word.into(),
        pause_reason: (s.word == SessionWord::Stopped)
            .then_some(s.pause_reason)
            .flatten()
            .map(Into::into),
        item: item.map(ItemId::new),
        title: s.title.clone(),
        last_event_at: s.last_event_at.into(),
        ended_at: s.ended_at.map(Into::into),
        share: s.share.into(),
        actions: api::views::action_views(rules::actions::session_actions(s.status, actor)),
        touched: touched
            .into_iter()
            .map(|(path, at)| TouchView {
                path,
                at: at.into(),
            })
            .collect(),
        limit_resets_at: (s.word == SessionWord::Stopped)
            .then_some(s.limit_resets_at)
            .flatten()
            .map(Into::into),
        plan: None,
        worked_at: None,
    }
}

fn item_view(i: &ItemRow, holder: Option<&SessionRow>, actor: &Actor) -> ItemView {
    let facts = rules::actions::ItemFacts {
        status: i.status,
        source: i.source,
        intake: i.intake,
        claim: i.claim_status,
        open_offer: false,
    };
    ItemView {
        id: ItemId::new(&i.id),
        source: i.source.into(),
        number: i.number,
        title: i.title.clone(),
        status: i.status.into(),
        holder: match (holder, i.claim_status, i.lease_until) {
            (Some(s), Some(claim), Some(lease)) => Some(HolderView {
                session: SessionId::new(&s.id),
                handle: SessionHandle::new(&s.handle),
                agent: s.agent.into(),
                person: None,
                claim: claim.into(),
                lease_until: lease.into(),
                paths: Vec::new(),
            }),
            _ => None,
        },
        saved_work_at: None,
        version: i.version,
        share: i.share.into(),
        actions: api::views::action_views(rules::actions::item_actions(&facts, actor)),
    }
}

impl Store {
    /// The board of a repository, for a reader on `surface`. For a team repository whose copy
    /// the core saved, the copy, with its `as_of` and with this machine's id for the
    /// repository; otherwise this machine's own records, with `as_of` empty.
    pub fn board(&mut self, repository: &str, surface: Surface, now: Millis) -> Result<Board> {
        let repo = self.repository(repository, now)?;
        if repo.home != Home::Machine
            && let Some(copy) = self.team_copy(repository, now)?
        {
            let mut board = copy.board;
            board.as_of = Some(copy.as_of.into());
            // The team has its own id for this repository. A reader on this machine asked by
            // this machine's id, and matches the answer against the repositories and projects
            // it knows here, so the board names the repository the same way.
            board.repository.id = api::RepositoryId::new(&repo.id);
            // Fill missing titles from local SQLite so sessions show their prompt immediately
            // even before the server round-trip settles.
            let local_titles: std::collections::HashMap<String, String> = self
                .read(now, |tx| {
                    let mut stmt = tx.prepare_cached(
                        "SELECT id, title FROM sessions WHERE repository_id = ?1 AND title IS NOT NULL",
                    )?;
                    let rows = stmt.query_map([repository], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                    })?;
                    Ok(rows.collect::<rusqlite::Result<std::collections::HashMap<_, _>>>()?)
                })
                .unwrap_or_default();
            // What became of each message, by what is known here of the sessions: the server knows
            // less, and says less.
            let words = self.read(now, |tx| {
                let lines = crate::sent::Lines {
                    repository,
                    board: Some(&board),
                };
                let mut words = Vec::new();
                for m in board.notices.iter().chain(&board.questions) {
                    let way = match (m.address(), &m.to_session) {
                        (rules::message::Address::Session, Some(s)) => {
                            Some(lines.way(tx, s.as_str())?)
                        }
                        _ => None,
                    };
                    let passing = match &way {
                        Some(w) => crate::sent::passing(tx, &lines, m, &w.through, now)?,
                        None => rules::message::Passing::Nobody,
                    };
                    words.push(m.word_now(way.map(|w| w.reach), passing, now));
                }
                Ok(words)
            })?;
            let messages = board.notices.iter_mut().chain(&mut board.questions);
            for (m, word) in messages.zip(words) {
                m.word = word;
            }
            for s in &mut board.sessions {
                if s.title.is_none()
                    && let Some(t) = local_titles.get(s.id.as_str())
                {
                    s.title = Some(t.clone());
                }
            }
            return Ok(board);
        }
        let actor = local_actor(surface);
        let since = Millis(now.0.saturating_sub(HISTORY_WINDOW.0));
        self.read(now, |tx| {
            let repo = repositories::get(tx, repository)?;
            let machine_name: String = tx
                .prepare_cached("SELECT name FROM machine WHERE one = 1")?
                .query_row([], |r| r.get(0))
                .unwrap_or_default();
            let open: Vec<String> = SessionState::ALL
                .iter()
                .filter(|s| s.is_open())
                .map(|s| format!("'{}'", s.as_str()))
                .collect();
            let mut stmt = tx.prepare_cached(&format!(
                "SELECT {} FROM temp.session_now
                 WHERE repository_id = ?1
                   AND (state IN ({}) OR (ended_at IS NOT NULL AND ended_at >= ?2))
                 ORDER BY last_event_at DESC, id
                 LIMIT {HISTORY_LIMIT}",
                sessions::COLUMNS,
                open.join(",")
            ))?;
            let mut rows = stmt.query(params![repository, since.0])?;
            let mut session_rows = Vec::new();
            while let Some(r) = rows.next()? {
                session_rows.push(sessions::from_row(r)?);
            }
            let item_rows = items::list(tx, repository)?;
            let mut counts = Counts::default();
            let mut item_views = Vec::new();
            for i in &item_rows {
                match i.status {
                    ItemStatus::Ready => counts.ready += 1,
                    ItemStatus::InProgress => counts.in_progress += 1,
                    _ => {}
                }
                // Closed items stay off the board.
                if i.status == ItemStatus::Done {
                    continue;
                }
                let holder = match &i.holder {
                    Some(h) => Some(sessions::get(tx, h)?),
                    None => None,
                };
                item_views.push(item_view(i, holder.as_ref(), &actor));
            }
            let continued = crate::session_links::continued(tx)?;
            let mut session_views = Vec::new();
            for s in &session_rows {
                if s.word == SessionWord::Stopped && !continued.contains(&s.id) {
                    counts.needs_you += 1;
                }
                let item = crate::claims::held_item(tx, &s.id)?;
                // What an open session edited; a closed one lists none, as on the server.
                let touched = if s.state.is_open() {
                    sessions::touched(tx, &s.id)?
                } else {
                    Vec::new()
                };
                session_views.push(session_view(s, &machine_name, item, touched, &actor));
            }
            // Two sessions on one board never print the same handle.
            let mut ids: Vec<String> = session_views
                .iter()
                .map(|v| v.id.as_str().to_owned())
                .chain(
                    item_views
                        .iter()
                        .filter_map(|i| i.holder.as_ref().map(|h| h.session.as_str().to_owned())),
                )
                .collect();
            ids.sort();
            ids.dedup();
            let id_refs: Vec<&str> = ids.iter().map(String::as_str).collect();
            let handles: std::collections::HashMap<&str, String> = id_refs
                .iter()
                .copied()
                .zip(rules::session::distinct_handles(&id_refs))
                .collect();
            for v in &mut session_views {
                if let Some(h) = handles.get(v.id.as_str()) {
                    v.handle = SessionHandle::new(h);
                }
            }
            for h in item_views.iter_mut().filter_map(|i| i.holder.as_mut()) {
                if let Some(handle) = handles.get(h.session.as_str()) {
                    h.handle = SessionHandle::new(handle);
                }
            }
            Ok(Board {
                server_time: now.into(),
                repository: RepositoryRef {
                    id: api::RepositoryId::new(&repo.id),
                    name: repo.name.clone(),
                    home: repo.home.into(),
                    team: repo.team_id.clone().map(api::TeamId::new),
                },
                items: item_views,
                sessions: session_views,
                questions: vec![],
                notices: vec![],
                notes: vec![],
                counts,
                links: None,
                as_of: None,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::tests::event;
    use crate::test_support::*;
    use rules::session::HookEvent;

    #[test]
    fn the_board_shows_both_sessions_and_who_holds_what() {
        let mut s = store();
        let mut a = event(HookEvent::AfterTools, 1);
        a.paths = vec!["src/a.rs".into()];
        s.apply_event(&a, T0).unwrap();
        let mut b = event(HookEvent::Prompt, 2);
        b.external_id = "conv-2".into();
        let b = s.apply_event(&b, T0).unwrap().session.unwrap();
        s.add_issue(&b.repository_id, 7, "Ready one", T0).unwrap();
        let board = s.board(&b.repository_id, Surface::Command, T0).unwrap();
        assert_eq!(board.sessions.len(), 2);
        assert_eq!(board.items.len(), 2);
        assert_eq!(board.counts.in_progress, 1);
        assert_eq!(board.counts.ready, 1);
        let held = board.items.iter().find(|i| i.holder.is_some()).unwrap();
        assert_eq!(held.status.as_str(), "in_progress");
        assert_eq!(board.as_of, None);
        // The JSON is the API's.
        let json = serde_json::to_value(&board).unwrap();
        assert!(json["items"][0]["actions"].is_array());
    }

    #[test]
    fn a_local_board_lists_what_an_open_session_edited_newest_first() {
        let mut s = store();
        let mut a = event(HookEvent::AfterTools, 1);
        a.paths = vec!["src/a.rs".into(), "docs/a note.md".into()];
        s.apply_event(&a, T0).unwrap();
        let mut b = event(HookEvent::AfterTools, 2);
        b.paths = vec!["src/b.rs".into()];
        let row = s.apply_event(&b, T0).unwrap().session.unwrap();
        assert_eq!(
            s.repository(&row.repository_id, T0).unwrap().home,
            Home::Machine
        );
        let board = s.board(&row.repository_id, Surface::App, T0).unwrap();
        let touched: Vec<(&str, i64)> = board.sessions[0]
            .touched
            .iter()
            .map(|t| (t.path.as_str(), t.at.0))
            .collect();
        assert_eq!(
            touched,
            [
                ("src/b.rs", T0.0 + 2),
                ("docs/a note.md", T0.0 + 1),
                ("src/a.rs", T0.0 + 1),
            ]
        );
        assert_eq!(s.touched(&row.id, T0).unwrap().len(), 3);
    }

    /// One session has one handle everywhere: the store derives it from the id, as the server
    /// does, and a typed handle finds the session. Before, the store made a random handle the
    /// server never knew.
    #[test]
    fn a_session_has_one_handle_everywhere() {
        let mut s = store();
        let a = s
            .apply_event(&event(HookEvent::Start, 1), T0)
            .unwrap()
            .session
            .unwrap();
        assert_eq!(a.handle, rules::session::handle(&a.id));
        let board = s.board(&a.repository_id, Surface::Command, T0).unwrap();
        assert_eq!(
            board.sessions[0].handle.as_str(),
            rules::session::handle(&a.id)
        );
        assert_eq!(s.session(&a.handle, T0).unwrap().id, a.id);
        assert_eq!(
            s.session(&a.handle.to_uppercase().replace("S_", "s_"), T0)
                .unwrap()
                .id,
            a.id
        );
        assert_eq!(
            s.session("s_zzzzzz", T0).unwrap_err().code(),
            Some(rules::Code::NotFound)
        );
    }

    /// Two sessions whose ids start alike: the board prints longer handles, and the short one
    /// typed is refused, naming them, instead of picking one.
    #[test]
    fn two_sessions_with_one_short_handle_are_told_apart() {
        let mut s = store();
        let r = s
            .apply_event(&event(HookEvent::Start, 1), T0)
            .unwrap()
            .session
            .unwrap()
            .repository_id;
        for (id, conv) in [("abcdef12-0000", "c-1"), ("abcdef34-0000", "c-2")] {
            s.conn()
                .execute(
                    "INSERT INTO sessions (id, repository_id, agent, external_id, machine_id,
                       state, started_at, last_event_at, last_event_seq, fresh_until)
                     VALUES (?1, ?2, 'codex', ?3, 'm', 'working', 1, 1, 1, ?4)",
                    params![id, r, conv, T0.0 + 60_000],
                )
                .unwrap();
        }
        let board = s.board(&r, Surface::Command, T0).unwrap();
        let mut shown: Vec<&str> = board.sessions.iter().map(|v| v.handle.as_str()).collect();
        shown.sort();
        shown.dedup();
        assert_eq!(shown.len(), board.sessions.len(), "{shown:?}");
        assert!(shown.contains(&"s_abcdef1"), "{shown:?}");
        let err = s.session("s_abcdef", T0).unwrap_err();
        assert_eq!(err.code(), Some(rules::Code::BadInput));
        assert!(err.to_string().contains("s_abcdef1"), "{err}");
        assert_eq!(s.session("s_abcdef3", T0).unwrap().id, "abcdef34-0000");
    }

    #[test]
    fn board_exposes_prompt_title_and_keeps_14_day_history() {
        let mut s = store();
        let mut p = event(HookEvent::Prompt, 1);
        p.title = Some("Inspect login refresh flow".into());
        let sess = s.apply_event(&p, T0).unwrap().session.unwrap();
        let board = s.board(&sess.repository_id, Surface::Command, T0).unwrap();
        assert_eq!(
            board.sessions[0].title.as_deref(),
            Some("Inspect login refresh flow")
        );
        // End the session; it remains visible in board History within 14 days.
        let mut end = event(HookEvent::End, 2);
        end.at = T0.0 + 1_000;
        s.apply_event(&end, Millis(T0.0 + 1_000)).unwrap();
        let day_7 = Millis(T0.0 + 7 * 24 * 60 * 60 * 1000);
        let b7 = s
            .board(&sess.repository_id, Surface::Command, day_7)
            .unwrap();
        assert_eq!(b7.sessions.len(), 1);
        assert_eq!(b7.sessions[0].word.as_str(), "ended");
        assert_eq!(
            b7.sessions[0].title.as_deref(),
            Some("Inspect login refresh flow")
        );
        // Past 14 days, it ages out of the board.
        let day_15 = Millis(T0.0 + 15 * 24 * 60 * 60 * 1000);
        let b15 = s
            .board(&sess.repository_id, Surface::Command, day_15)
            .unwrap();
        assert!(b15.sessions.is_empty());
    }
}
