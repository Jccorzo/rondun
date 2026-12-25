//! Repositories and their home (plan 01, "Where the truth is: the repository's home").

use crate::error::word;
use crate::{Result, Store, StoreError, new_id};
use rules::attention::TeamCopyAnswer;
use rules::repository::{Home, HomeMove, Overlap, Settings, Watching, home_step};
use rules::{ClosedList, Code, Millis, Refusal};
use rusqlite::{Row, Transaction, params};

/// How a repository is found: its root key and its name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositorySpec {
    /// `github:<number>`, the cleaned remote address, or `path:<root>` for a repository with
    /// no remote. Whoever reads a tool's event decides it; the store only compares it.
    pub root_key: String,
    pub name: String,
}

/// A repository row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositoryRow {
    pub id: String,
    pub root_key: String,
    pub name: String,
    pub watching: Watching,
    pub home: Home,
    pub team_id: Option<String>,
    pub team_repository_id: Option<String>,
    pub overlap: Overlap,
    pub lease: Millis,
    pub idle_lease: Millis,
    pub version: i64,
    /// Seen for the first time, and the core has not yet decided where it goes
    /// (`rules::moves::new_repository_step`).
    pub placing: bool,
    /// One of the person's teams has this repository, as the core found it or a refused move
    /// said; with the person's answer to the card, once given.
    pub team_copy: Option<api::views::TeamCopy>,
    pub team_copy_answer: Option<TeamCopyAnswer>,
    /// The same repository under its address, for one that rondun first saw before it had any
    /// ([`Store::became`]).
    pub became: Option<String>,
}

pub(crate) const COLUMNS: &str = "id, root_key, name, watching, home, team_id, team_repository_id, overlap, lease_ms, idle_ms, version, placing, team_copy, team_copy_answer, became";

pub(crate) fn from_row(r: &Row<'_>) -> Result<RepositoryRow> {
    Ok(RepositoryRow {
        id: r.get(0)?,
        root_key: r.get(1)?,
        name: r.get(2)?,
        watching: word(&r.get::<_, String>(3)?)?,
        home: word(&r.get::<_, String>(4)?)?,
        team_id: r.get(5)?,
        team_repository_id: r.get(6)?,
        overlap: word(&r.get::<_, String>(7)?)?,
        lease: Millis(r.get(8)?),
        idle_lease: Millis(r.get(9)?),
        version: r.get(10)?,
        placing: r.get::<_, i64>(11)? == 1,
        team_copy: r
            .get::<_, Option<String>>(12)?
            .map(|t| serde_json::from_str(&t))
            .transpose()?,
        team_copy_answer: r
            .get::<_, Option<String>>(13)?
            .map(|w| word(&w))
            .transpose()?,
        became: r.get(14)?,
    })
}

pub(crate) fn get(tx: &Transaction<'_>, id: &str) -> Result<RepositoryRow> {
    let mut stmt =
        tx.prepare_cached(&format!("SELECT {COLUMNS} FROM repositories WHERE id = ?1"))?;
    let mut rows = stmt.query([id])?;
    match rows.next()? {
        Some(r) => from_row(r),
        None => Err(Refusal::new(Code::NotFound).into()),
    }
}

/// Whether `folder` is `top` or inside it, both as text.
pub(crate) fn holds(top: &str, folder: &str) -> bool {
    let plain = |p: &str| p.replace('\\', "/").trim_end_matches('/').to_owned();
    plain(folder)
        .strip_prefix(&plain(top))
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

pub(crate) fn find_by_key(tx: &Transaction<'_>, root_key: &str) -> Result<Option<RepositoryRow>> {
    let mut stmt = tx.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM repositories WHERE root_key = ?1"
    ))?;
    let mut rows = stmt.query([root_key])?;
    match rows.next()? {
        Some(r) => Ok(Some(from_row(r)?)),
        None => Ok(None),
    }
}

/// Finds the repository by its key, or makes it, inside a write.
///
/// A new row is made `placing`: where it goes is decided later by the core
/// (`rules::moves::new_repository_step`), not here. Whoever makes the row, often a hook with
/// a 2 second budget, cannot ask the server which of the person's teams have this address,
/// and a repository must never be sent to the workspace before that answer is known. So the
/// row stays on this machine (`home = machine`) until the core's next pass asks
/// `POST /v0/me/team-copies` and takes the step (`Store::place_repository`).
pub(crate) fn ensure(tx: &Transaction<'_>, spec: &RepositorySpec) -> Result<RepositoryRow> {
    if let Some(found) = find_by_key(tx, &spec.root_key)? {
        return Ok(found);
    }
    tx.execute(
        "INSERT INTO repositories (id, root_key, name, placing) VALUES (?1, ?2, ?3, 1)
         ON CONFLICT (root_key) DO NOTHING",
        params![new_id(), spec.root_key, spec.name],
    )?;
    find_by_key(tx, &spec.root_key)?.ok_or_else(|| Refusal::new(Code::NotFound).into())
}

impl Store {
    /// The repository with this root key, made if it is new.
    pub fn ensure_repository(
        &mut self,
        spec: &RepositorySpec,
        now: Millis,
    ) -> Result<RepositoryRow> {
        self.write(now, |tx| ensure(tx, spec))
    }

    /// The repository with this root key, if this machine knows it.
    pub fn repository_by_key(
        &mut self,
        root_key: &str,
        now: Millis,
    ) -> Result<Option<RepositoryRow>> {
        self.read(now, |tx| find_by_key(tx, root_key))
    }

    /// The repository with this id.
    pub fn repository(&mut self, id: &str, now: Millis) -> Result<RepositoryRow> {
        self.read(now, |tx| get(tx, id))
    }

    /// Every repository this machine knows, by name.
    /// The checkout folders a repository was seen in, the one seen last first.
    pub fn checkouts(&mut self, repository: &str, now: Millis) -> Result<Vec<String>> {
        self.read(now, |tx| {
            let mut stmt = tx.prepare_cached(
                "SELECT folder FROM checkouts WHERE repository_id = ?1
                 ORDER BY last_seen_at DESC, folder",
            )?;
            let rows = stmt.query_map([repository], |r| r.get(0))?;
            Ok(rows.collect::<rusqlite::Result<Vec<String>>>()?)
        })
    }

    /// Records a folder on disk where a repository (or linked plain folder) lives.
    pub fn record_checkout(&mut self, repository: &str, folder: &str, now: Millis) -> Result<()> {
        if folder.is_empty() {
            return Ok(());
        }
        self.write(now, |tx| {
            tx.execute(
                "INSERT INTO checkouts (repository_id, folder, first_seen_at, last_seen_at)
                 VALUES (?1, ?2, ?3, ?3)
                 ON CONFLICT (repository_id, folder) DO UPDATE
                   SET last_seen_at = max(checkouts.last_seen_at, excluded.last_seen_at)",
                params![repository, folder, now.0],
            )?;
            Ok(())
        })
    }

    /// Finds the tracked repository or linked plain folder that matches `folder` or is its
    /// nearest tracked ancestor.
    pub fn find_repository_by_folder(
        &mut self,
        folder: &str,
        now: Millis,
    ) -> Result<Option<(RepositoryRow, String)>> {
        self.read(now, |tx| {
            let mut stmt = tx.prepare_cached(
                "SELECT c.repository_id, c.folder FROM checkouts c ORDER BY length(c.folder) DESC",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let repo_id: String = r.get(0)?;
                let tracked: String = r.get(1)?;
                if holds(&tracked, folder) {
                    let repo = get(tx, &repo_id)?;
                    return Ok(Some((repo, tracked)));
                }
            }
            Ok(None)
        })
    }

    /// Finds the most recently active tracked repository or folder nested inside `parent_folder`
    /// (for multi-repo workspaces opened at a parent directory that has no `.git` of its own).
    pub fn find_child_repository_under(
        &mut self,
        parent_folder: &str,
        now: Millis,
    ) -> Result<Option<(RepositoryRow, String)>> {
        let normalized = parent_folder.replace('\\', "/");
        let trimmed = normalized.trim_end_matches('/');
        if trimmed.is_empty() {
            return Ok(None);
        }
        self.read(now, |tx| {
            let mut stmt = tx.prepare_cached(
                "SELECT c.repository_id, c.folder FROM checkouts c
                 ORDER BY c.last_seen_at DESC, length(c.folder) ASC",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let repo_id: String = r.get(0)?;
                let tracked: String = r.get(1)?;
                let tracked_norm = tracked.replace('\\', "/");
                let tracked_trim = tracked_norm.trim_end_matches('/');
                if tracked_trim
                    .strip_prefix(trimmed)
                    .is_some_and(|rest| rest.starts_with('/'))
                {
                    let repo = get(tx, &repo_id)?;
                    return Ok(Some((repo, tracked)));
                }
            }
            Ok(None)
        })
    }

    pub fn repositories(&mut self, now: Millis) -> Result<Vec<RepositoryRow>> {
        self.read(now, |tx| {
            let mut stmt = tx.prepare_cached(&format!(
                "SELECT {COLUMNS} FROM repositories ORDER BY name, id"
            ))?;
            let mut rows = stmt.query([])?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                out.push(from_row(r)?);
            }
            Ok(out)
        })
    }

    /// Moves a repository's home, decided by `rules::repository::home_step` and guarded by
    /// `WHERE home = <from>`. `team` is the team's id and the team's repository id: needed for
    /// `ConfirmJoin`, kept through `joining` and `team`, and cleared on the way back to
    /// `machine`. `JoinAnswered` counts the join's pending outbox rows itself, in the same write.
    pub fn move_home(
        &mut self,
        repository: &str,
        mv: HomeMove,
        team: Option<(&str, &str)>,
        now: Millis,
    ) -> Result<RepositoryRow> {
        self.write(now, |tx| {
            let repo = get(tx, repository)?;
            let mv = match mv {
                HomeMove::JoinAnswered { .. } => {
                    let pending: u32 = tx.query_row(
                        "SELECT count(*) FROM outbox WHERE repository_id = ?1 AND from_join = 1
                         AND upload = 'pending'",
                        [repository],
                        |r| r.get(0),
                    )?;
                    HomeMove::JoinAnswered {
                        pending_from_join: pending,
                    }
                }
                other => other,
            };
            let to = home_step(repo.home, mv)?;
            let (team_id, team_repo) = match (to, team) {
                (Home::Machine, _) => (None, None),
                (_, Some((t, r))) => (Some(t.to_owned()), Some(r.to_owned())),
                (_, None) if repo.team_id.is_some() => {
                    (repo.team_id.clone(), repo.team_repository_id.clone())
                }
                (_, None) => {
                    return Err(Refusal::with_message(
                        Code::BadInput,
                        "Joining a team needs the team's id.",
                    )
                    .into());
                }
            };
            let changed = tx.execute(
                "UPDATE repositories SET home = ?1, team_id = ?2, team_repository_id = ?3,
                   version = version + 1
                 WHERE id = ?4 AND home = ?5",
                params![
                    to.as_str(),
                    team_id,
                    team_repo,
                    repository,
                    repo.home.as_str()
                ],
            )?;
            if changed != 1 {
                return Err(Refusal::new(Code::Stale).into());
            }
            get(tx, repository)
        })
    }

    /// Saves a repository's settings with the version the person saw; an old version is 409
    /// `stale` and nothing is saved.
    pub fn save_settings(
        &mut self,
        repository: &str,
        settings: &Settings,
        seen_version: i64,
        now: Millis,
    ) -> Result<RepositoryRow> {
        self.write(now, |tx| {
            let repo = get(tx, repository)?;
            rules::repository::save_settings(settings, seen_version, repo.version)?;
            let changed = tx.execute(
                "UPDATE repositories SET overlap = ?1, lease_ms = ?2, idle_ms = ?3,
                   version = version + 1
                 WHERE id = ?4 AND version = ?5",
                params![
                    settings.overlap.as_str(),
                    settings.lease.0,
                    settings.idle_lease.0,
                    repository,
                    seen_version
                ],
            )?;
            if changed != 1 {
                return Err(Refusal::new(Code::Stale).into());
            }
            get(tx, repository)
        })
    }

    /// Turns recording on or off for a repository.
    pub fn set_watching(
        &mut self,
        repository: &str,
        watching: Watching,
        now: Millis,
    ) -> Result<()> {
        self.write(now, |tx| {
            let n = tx.execute(
                "UPDATE repositories SET watching = ?1 WHERE id = ?2",
                params![watching.as_str(), repository],
            )?;
            if n == 0 {
                return Err(StoreError::Refused(Refusal::new(Code::NotFound)));
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::test_support::*;
    use rules::Code;
    use rules::repository::{Home, HomeMove, Settings};

    #[test]
    fn a_repository_is_made_once_per_key() {
        let mut s = store();
        let a = repo(&mut s);
        let b = repo(&mut s);
        assert_eq!(a.id, b.id);
        assert_eq!(a.home, Home::Machine);
        assert_eq!(a.lease, rules::repository::LEASE_DEFAULT);
    }

    #[test]
    fn home_moves_follow_the_rules_and_check_the_old_home() {
        let mut s = store();
        let r = repo(&mut s);
        let err = s
            .move_home(&r.id, HomeMove::ConfirmJoin, None, T0)
            .unwrap_err();
        assert_eq!(err.code(), Some(Code::BadInput));
        let j = s
            .move_home(&r.id, HomeMove::ConfirmJoin, Some(("t1", "tr1")), T0)
            .unwrap();
        assert_eq!(j.home, Home::Joining);
        assert_eq!(j.team_id.as_deref(), Some("t1"));
        // A second confirm is refused: joining is not machine.
        let err = s
            .move_home(&r.id, HomeMove::ConfirmJoin, Some(("t1", "tr1")), T0)
            .unwrap_err();
        assert_eq!(err.code(), Some(Code::WrongState));
        let t = s
            .move_home(
                &r.id,
                HomeMove::JoinAnswered {
                    pending_from_join: 0,
                },
                None,
                T0,
            )
            .unwrap();
        assert_eq!(t.home, Home::Team);
        let l = s.move_home(&r.id, HomeMove::Leave, None, T0).unwrap();
        assert_eq!(l.home, Home::Leaving);
        let m = s.move_home(&r.id, HomeMove::LeftCleared, None, T0).unwrap();
        assert_eq!(m.home, Home::Machine);
        assert_eq!(m.team_id, None);
    }

    #[test]
    fn settings_saved_from_an_old_version_are_refused() {
        let mut s = store();
        let r = repo(&mut s);
        let new = Settings {
            lease: rules::Millis::minutes(30),
            ..Settings::default()
        };
        let saved = s.save_settings(&r.id, &new, r.version, T0).unwrap();
        assert_eq!(saved.lease, rules::Millis::minutes(30));
        let err = s.save_settings(&r.id, &new, r.version, T0).unwrap_err();
        assert_eq!(err.code(), Some(Code::Stale));
    }
}
