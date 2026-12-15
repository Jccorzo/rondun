//! The board (`GET /board`, `rondun board`): who is on what, in the same JSON as the server
//! (`api::requests::Board`). Words and actions come from the views and `rules::actions`; nothing
//! here decides a state.

use crate::items::{self, ItemRow};
use crate::sessions::{self, SessionRow};
use crate::{Result, Store, repositories};
use api::requests::Board;
use api::views::{Counts, HolderView, ItemView, RepositoryRef, SessionView};
use api::{ItemId, MachineId, MachineRef, SessionHandle, SessionId};
use rules::actions::{Actor, Surface};
use rules::item::ItemStatus;
use rules::people::Role;
use rules::repository::Home;
use rules::session::{SessionState, SessionWord};
use rules::{ClosedList, Millis};
use rusqlite::params;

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
        title: None,
        last_event_at: s.last_event_at.into(),
        ended_at: s.ended_at.map(Into::into),
        share: s.share.into(),
        actions: api::views::action_views(rules::actions::session_actions(s.status, actor)),
        touched: Vec::new(),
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
    /// the core saved, the copy, with its `as_of`; otherwise this machine's own records, with
    /// `as_of` empty.
    pub fn board(&mut self, repository: &str, surface: Surface, now: Millis) -> Result<Board> {
        let repo = self.repository(repository, now)?;
        if repo.home != Home::Machine
            && let Some(copy) = self.team_copy(repository, now)?
        {
            let mut board = copy.board;
            board.as_of = Some(copy.as_of.into());
            return Ok(board);
        }
        let actor = local_actor(surface);
        self.read(now, |tx| {
            let repo = repositories::get(tx, repository)?;
            let machine_name: String = tx
                .query_row("SELECT name FROM machine WHERE one = 1", [], |r| r.get(0))
                .unwrap_or_default();
            let open: Vec<String> = SessionState::ALL
                .iter()
                .filter(|s| s.is_open())
                .map(|s| format!("'{}'", s.as_str()))
                .collect();
            let mut stmt = tx.prepare(&format!(
                "SELECT {} FROM temp.session_now WHERE repository_id = ?1 AND state IN ({})
                 ORDER BY last_event_at DESC, id",
                sessions::COLUMNS,
                open.join(",")
            ))?;
            let mut rows = stmt.query(params![repository])?;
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
            let mut session_views = Vec::new();
            for s in &session_rows {
                if s.word == SessionWord::Stopped {
                    counts.needs_you += 1;
                }
                let item = crate::claims::held_item(tx, &s.id)?;
                session_views.push(session_view(s, &machine_name, item, &actor));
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
                },
                items: item_views,
                sessions: session_views,
                questions: vec![],
                notes: vec![],
                counts,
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
}
