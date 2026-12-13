//! The board (`GET /board`, `agent-sync board`): who is on what, in the same JSON as the server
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
}
