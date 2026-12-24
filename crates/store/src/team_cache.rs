//! Locally cached team metadata (for display names without raw UUIDs) and per-session project
//! workspace file reads/writes.

use crate::error::word;
use crate::{Result, Store};
use rules::people::Role;
use rules::{ClosedList, Millis};
use rusqlite::{OptionalExtension, Transaction, params};

/// The source of an access row for a file that rondun itself named to the session when it
/// started. The session may never have opened it.
pub const BRIEFING: &str = "Session briefing";

/// One cached team row from `GET /v0/me`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamCacheRow {
    pub id: String,
    pub name: String,
    pub role: Role,
    pub is_personal: bool,
    pub updated_at: Millis,
    /// The team's cloud as the server said it (`TeamView::cloud`); `None` from an older server.
    pub cloud: Option<api::views::CloudView>,
}

impl TeamCacheRow {
    /// The row for a team as `GET /v0/me` (or a team's creation) shows it.
    pub fn of_view(team: &api::views::TeamView, now: Millis) -> TeamCacheRow {
        TeamCacheRow {
            id: team.id.as_str().to_owned(),
            name: team.name.clone(),
            role: team.role.known().unwrap_or(Role::Member),
            is_personal: team.is_personal,
            updated_at: now,
            cloud: team.cloud.clone(),
        }
    }
}

fn cloud_json(cloud: &Option<api::views::CloudView>) -> Result<Option<String>> {
    Ok(cloud.as_ref().map(serde_json::to_string).transpose()?)
}

/// One project file read or written by a session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionAccessRow {
    pub session_id: String,
    pub project_id: String,
    pub project_name: String,
    pub path: String,
    /// `"read"` or `"write"`.
    pub access: String,
    pub source: String,
    /// The last time, and the first one.
    pub at: Millis,
    pub first_at: Millis,
}

/// What is left of two rows of one session, file and kind of access: the stored one, and `excluded`.
const ACCESS_MEETS: &str = "ON CONFLICT (session_id, project_id, path, access) DO UPDATE
   -- What a briefing named counts from when the session opened it by itself.
   SET first_at = CASE WHEN session_project_access.source = ?1
                       THEN coalesce(excluded.first_at, excluded.at)
                       ELSE min(coalesce(session_project_access.first_at,
                                         session_project_access.at),
                                coalesce(excluded.first_at, excluded.at)) END,
       source = excluded.source,
       at = max(session_project_access.at, excluded.at)
   -- A file the session opened by itself stays so when a briefing names it again.
   WHERE excluded.source <> ?1 OR session_project_access.source = ?1";

fn record_access(
    tx: &Transaction<'_>,
    session_id: &str,
    project_id: &str,
    path: &str,
    access: &str,
    source: &str,
    now: Millis,
) -> Result<()> {
    // Nothing for a session or a project that isn't in this store, such as a teammate's session.
    tx.prepare_cached(&format!(
        "INSERT INTO session_project_access
           (session_id, project_id, path, access, source, at, first_at)
         SELECT s.id, p.id, ?4, ?5, ?6, ?7, ?7 FROM sessions s, projects p
          WHERE s.id = ?2 AND p.id = ?3
         {ACCESS_MEETS}"
    ))?
    .execute(params![
        BRIEFING, session_id, project_id, path, access, source, now.0
    ])?;
    Ok(())
}

/// What sessions read and wrote in `from` is of `to` from now on.
pub(crate) fn move_access(tx: &Transaction<'_>, from: &str, to: &str) -> Result<()> {
    tx.execute(
        &format!(
            "INSERT INTO session_project_access
               (session_id, project_id, path, access, source, at, first_at)
             SELECT session_id, ?3, path, access, source, at, first_at
               FROM session_project_access WHERE project_id = ?2
             {ACCESS_MEETS}"
        ),
        params![BRIEFING, from, to],
    )?;
    tx.execute(
        "DELETE FROM session_project_access WHERE project_id = ?1",
        [from],
    )?;
    Ok(())
}

impl Store {
    /// Replaces the local cache of teams the signed-in person belongs to.
    pub fn save_teams(&mut self, teams: &[TeamCacheRow], now: Millis) -> Result<()> {
        self.write(now, |tx| {
            tx.execute("DELETE FROM teams", [])?;
            let mut stmt = tx.prepare_cached(
                "INSERT INTO teams (id, name, role, is_personal, updated_at, cloud)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            for t in teams {
                stmt.execute(params![
                    t.id,
                    t.name,
                    t.role.as_str(),
                    i64::from(t.is_personal),
                    t.updated_at.0,
                    cloud_json(&t.cloud)?
                ])?;
            }
            Ok(())
        })
    }

    /// Upserts one team in the local cache (for example right after creating a team).
    pub fn upsert_team(&mut self, team: &TeamCacheRow, now: Millis) -> Result<()> {
        self.write(now, |tx| {
            tx.execute(
                "INSERT INTO teams (id, name, role, is_personal, updated_at, cloud)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT (id) DO UPDATE
                   SET name = excluded.name,
                       role = excluded.role,
                       is_personal = excluded.is_personal,
                       updated_at = excluded.updated_at,
                       cloud = coalesce(excluded.cloud, teams.cloud)",
                params![
                    team.id,
                    team.name,
                    team.role.as_str(),
                    i64::from(team.is_personal),
                    team.updated_at.0,
                    cloud_json(&team.cloud)?
                ],
            )?;
            Ok(())
        })
    }

    /// Every cached team, personal workspace first.
    pub fn cached_teams(&mut self, now: Millis) -> Result<Vec<TeamCacheRow>> {
        self.read(now, |tx| {
            let mut stmt = tx.prepare_cached(
                "SELECT id, name, role, is_personal, updated_at, cloud FROM teams
                 ORDER BY is_personal DESC, name, id",
            )?;
            let mut rows = stmt.query([])?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                out.push(TeamCacheRow {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    role: word(&r.get::<_, String>(2)?)?,
                    is_personal: r.get::<_, i64>(3)? == 1,
                    updated_at: Millis(r.get(4)?),
                    cloud: r
                        .get::<_, Option<String>>(5)?
                        .map(|c| serde_json::from_str(&c))
                        .transpose()?,
                });
            }
            Ok(out)
        })
    }

    /// Cached display name of `team_id`, if known.
    pub fn team_name(&mut self, team_id: &str) -> Result<Option<String>> {
        self.read(Millis(0), |tx| {
            Ok(tx
                .query_row("SELECT name FROM teams WHERE id = ?1", [team_id], |r| {
                    r.get(0)
                })
                .optional()?)
        })
    }

    /// Records a project file read or write performed by a session.
    pub fn record_session_access(
        &mut self,
        session_id: &str,
        project_id: &str,
        path: &str,
        access: &str,
        source: &str,
        now: Millis,
    ) -> Result<()> {
        self.record_session_accesses(session_id, &[(project_id, path)], access, source, now)
    }

    /// The same for all the files of one event, each with its project, in one write.
    pub fn record_session_accesses(
        &mut self,
        session_id: &str,
        files: &[(&str, &str)],
        access: &str,
        source: &str,
        now: Millis,
    ) -> Result<()> {
        let files: Vec<_> = files.iter().filter(|(_, path)| !path.is_empty()).collect();
        if !matches!(access, "read" | "write") || files.is_empty() || source.is_empty() {
            return Ok(());
        }
        self.write(now, |tx| {
            for (project_id, path) in files {
                record_access(tx, session_id, project_id, path, access, source, now)?;
            }
            Ok(())
        })
    }

    /// Every project file read or written by one session, newest first.
    pub fn session_access(&mut self, session_id: &str) -> Result<Vec<SessionAccessRow>> {
        self.read(Millis(0), |tx| {
            let mut stmt = tx.prepare_cached(
                "SELECT a.session_id, a.project_id, p.name, a.path, a.access, a.source, a.at,
                        coalesce(a.first_at, a.at)
                 FROM session_project_access a
                 JOIN projects p ON p.id = a.project_id
                 WHERE a.session_id = ?1
                 ORDER BY a.at DESC, a.path",
            )?;
            let mut rows = stmt.query([session_id])?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                out.push(SessionAccessRow {
                    session_id: r.get(0)?,
                    project_id: r.get(1)?,
                    project_name: r.get(2)?,
                    path: r.get(3)?,
                    access: r.get(4)?,
                    source: r.get(5)?,
                    at: Millis(r.get(6)?),
                    first_at: Millis(r.get(7)?),
                });
            }
            Ok(out)
        })
    }

    /// Every project file access row across all sessions on this machine, newest first.
    pub fn all_session_access(&mut self, now: Millis) -> Result<Vec<SessionAccessRow>> {
        self.read(now, |tx| {
            let mut stmt = tx.prepare_cached(
                "SELECT a.session_id, a.project_id, p.name, a.path, a.access, a.source, a.at,
                        coalesce(a.first_at, a.at)
                 FROM session_project_access a
                 JOIN projects p ON p.id = a.project_id
                 ORDER BY a.at DESC, a.path",
            )?;
            let mut rows = stmt.query([])?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                out.push(SessionAccessRow {
                    session_id: r.get(0)?,
                    project_id: r.get(1)?,
                    project_name: r.get(2)?,
                    path: r.get(3)?,
                    access: r.get(4)?,
                    source: r.get(5)?,
                    at: Millis(r.get(6)?),
                    first_at: Millis(r.get(7)?),
                });
            }
            Ok(out)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RepositorySpec;
    use rules::session::{Agent, HookEvent};

    #[test]
    fn teams_cache_and_session_access_round_trip() {
        let mut store = Store::open_in_memory().unwrap();
        let t0 = Millis(1_000);
        store
            .save_teams(
                &[
                    TeamCacheRow {
                        id: "t-acme".into(),
                        name: "Acme".into(),
                        role: Role::Owner,
                        is_personal: false,
                        updated_at: t0,
                        cloud: None,
                    },
                    TeamCacheRow {
                        id: "t-personal".into(),
                        name: "Camilo's Workspace".into(),
                        role: Role::Owner,
                        is_personal: true,
                        updated_at: t0,
                        cloud: Some(api::views::CloudView {
                            access: rules::people::CloudAccess::Trial.into(),
                            trial_ends: Some(Millis(9_000).into()),
                        }),
                    },
                ],
                t0,
            )
            .unwrap();
        assert_eq!(store.team_name("t-acme").unwrap().as_deref(), Some("Acme"));
        let list = store.cached_teams(t0).unwrap();
        assert_eq!(list.len(), 2);
        assert!(list[0].is_personal);
        assert_eq!(
            list[0]
                .cloud
                .as_ref()
                .and_then(|c| c.known())
                .map(|c| c.access),
            Some(rules::people::CloudAccess::Trial)
        );
        assert_eq!(list[1].cloud, None);

        let repo = store
            .ensure_repository(
                &RepositorySpec {
                    root_key: "folder:/Users/camilo/notes".into(),
                    name: "notes".into(),
                },
                t0,
            )
            .unwrap();
        store
            .record_checkout(&repo.id, "/Users/camilo/notes", t0)
            .unwrap();
        let found = store
            .find_repository_by_folder("/Users/camilo/notes/sub/dir", t0)
            .unwrap()
            .expect("ancestor plain folder found");
        assert_eq!(found.0.id, repo.id);
        assert_eq!(found.1, "/Users/camilo/notes");

        let proj = store.create_project("p1", "notes", "notes").unwrap();
        let ev = store
            .apply_event(
                &crate::Event {
                    root_key: repo.root_key.clone(),
                    repository_name: repo.name.clone(),
                    agent: api::Word(Agent::ClaudeCode),
                    external_id: "conv-1".into(),
                    parent_id: None,
                    event: api::Word(HookEvent::Start),
                    reason: None,
                    attended: Some(true),
                    at: t0.0,
                    seq: 1,
                    paths: Vec::new(),
                    tool_digests: Vec::new(),
                    title: Some("Fix cart".into()),
                    repeat_key: None,
                    ran_shell: false,
                    carries_context: true,
                    takes_waiting: true,
                    transcript_path: None,
                    prompt: None,
                    folder: Some("/Users/camilo/notes".into()),
                    limit_resets_at: None,
                    tool: None,
                },
                t0,
            )
            .unwrap();
        let sess_id = ev.session.expect("session created").id;
        store
            .record_session_access(
                &sess_id,
                &proj.id,
                "notes/rollout.md",
                "write",
                "MCP write",
                Millis(2_000),
            )
            .unwrap();
        store
            .record_session_access(
                &sess_id,
                &proj.id,
                "README.md",
                "read",
                BRIEFING,
                Millis(1_500),
            )
            .unwrap();
        let rows = store.session_access(&sess_id).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].path, "notes/rollout.md");
        assert_eq!(rows[0].access, "write");
        assert_eq!(rows[1].path, "README.md");
        assert_eq!(rows[1].access, "read");

        // The session opens the file, and a later briefing names it again: it stays opened.
        for (source, at) in [("MCP read", 2_500), (BRIEFING, 3_000)] {
            store
                .record_session_access(&sess_id, &proj.id, "README.md", "read", source, Millis(at))
                .unwrap();
        }
        let rows = store.session_access(&sess_id).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].path, "README.md");
        assert_eq!(rows[0].source, "MCP read");
        assert_eq!(rows[0].at, Millis(2_500));
    }
}
