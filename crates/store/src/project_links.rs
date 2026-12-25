//! Which project of this machine a repository is in, and what moves it to another.
//!
//! The link is one row of `project_repositories`; every move of it is a write here or in
//! `projects`, decided by `rules::project`:
//!
//! ```text
//! rondun's own project   ── its team's list names another ──▶ in the team's (its old one: left)
//! a team's project       ── the team has it in another    ──▶ in that one (its old one: left)
//! a person's project     ── its team's list names another ──▶ stays, and the person is told
//! under its old key      ── it is known under a new one   ──▶ both in one project
//! under its old key      ── another repository is there   ──▶ in one of its own, on this machine
//! ```
//!
//! No file moves by any of this. A project of this machine that was left keeps its files until a
//! person shares it; one with nothing in it goes ([`Store::forget_left`]), and is there again when
//! something is written in its folder later ([`Store::written_again`]).
//!
//! Where a repository that left is now has one home, `project_repositories`: what the person is
//! told ([`Store::now_in`]) is read from there, so it is right after each single write, wherever
//! the repository goes. Only for one that stays, `left_projects.now_in` says where its team has it.

use crate::error::word;
use crate::projects::{InUse, ProjectRow, adopt, find, get, home_move, insert_seen, of_repository};
use crate::{Result, Store};
use api::project::ProjectView;
use rules::project::{
    Elsewhere, FolderGone, Follow, HereFacts, KeySide, LinkFacts, OneProject, PlacedBy,
    ProjectHomeMove, ProjectLink, name_from, next_name, one_project, project_link,
    team_has_it_elsewhere,
};
use rules::repository::Home;
use rules::{ClosedList, Millis};
use rusqlite::{OptionalExtension, Transaction, params};

/// Whether files are in a project's places on disk that no row says anything of yet. The caller
/// knows the disk, and holds the project's lock.
pub type OnDisk<'a> = &'a dyn Fn(&ProjectRow) -> bool;

/// What [`Store::into_the_teams`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IntoTeams {
    /// Nothing: it isn't out of place (any more), or that is known already.
    InPlace,
    /// Its project here had nothing in it and is the team's from now on, in the same folder.
    SameFolder,
    /// It is in the team's project now, in that one's folder.
    Gone,
    /// It stays in a project of this machine, and the person is told.
    StaysTold,
}

/// A folder name that was a project's and is none's now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GoneFolder {
    pub name: String,
    pub how: FolderGone,
    /// For one whose project went ([`FolderGone::Cleared`]): a repository that had left it, or was
    /// in it.
    pub left_by: Option<String>,
}

/// A repository that rondun saw before it had an address (`path:…`), and a folder it was seen in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Former {
    pub repository: String,
    pub root_key: String,
    pub folder: String,
    pub first_seen_at: Millis,
    pub last_seen_at: Millis,
    /// When the folder's git data was made, as it was while the repository had no address.
    pub git_made_at: Option<i64>,
}

/// The sessions of `repository` are told the folder of its project again, with the next answer
/// that can carry it: it is another one now.
pub(crate) fn tell_again(tx: &Transaction<'_>, repository: &str) -> Result<()> {
    tx.execute(
        "UPDATE sessions SET files_line_at = NULL, files_line_item = NULL
          WHERE repository_id = ?1 AND files_line_at IS NOT NULL",
        [repository],
    )?;
    Ok(())
}

/// `repository` is in `project`, by the word of `by`. It never left that one, then.
pub(crate) fn put_by(
    tx: &Transaction<'_>,
    repository: &str,
    project: &str,
    by: PlacedBy,
) -> Result<()> {
    tx.execute(
        "UPDATE project_repositories SET placed_by = ?3
          WHERE repository_id = ?1 AND project_id = ?2",
        params![repository, project, by.as_str()],
    )?;
    tx.execute(
        "DELETE FROM left_projects WHERE repository_id = ?1 AND project_id = ?2",
        params![repository, project],
    )?;
    crate::sending::settle(tx, project)
}

/// Moves `repository` into `to`, which this machine keeps, and remembers the project it left.
fn move_into(tx: &Transaction<'_>, repository: &str, to: &str) -> Result<()> {
    if let Some(old) = of_repository(tx, repository)? {
        if old.id == to {
            return Ok(());
        }
        record_left(tx, repository, &old.id)?;
    }
    tx.execute(
        "INSERT INTO project_repositories (repository_id, project_id) VALUES (?1, ?2)
         ON CONFLICT (repository_id) DO UPDATE SET project_id = excluded.project_id, placed_at = 0",
        params![repository, to],
    )?;
    put_by(tx, repository, to, PlacedBy::Rondun)?;
    tell_again(tx, repository)
}

/// `repository` left `project`: what is still in that one's places is told.
pub(crate) fn record_left(tx: &Transaction<'_>, repository: &str, project: &str) -> Result<()> {
    put_left(tx, repository, project, None)
}

/// `repository` stays in `project`, and its team has it in `now_in`.
fn record_told(tx: &Transaction<'_>, repository: &str, project: &str, now_in: &str) -> Result<()> {
    put_left(tx, repository, project, Some(now_in))
}

fn put_left(
    tx: &Transaction<'_>,
    repository: &str,
    project: &str,
    now_in: Option<&str>,
) -> Result<()> {
    tx.execute(
        "INSERT INTO left_projects (repository_id, project_id, now_in) VALUES (?1, ?2, ?3)
         ON CONFLICT (repository_id, project_id) DO UPDATE SET now_in = excluded.now_in",
        params![repository, project, now_in],
    )?;
    Ok(())
}

/// A person took `repository` out of `project` for another one. If it was told that its team has
/// it elsewhere, it has left now.
pub(crate) fn told_one_goes(tx: &Transaction<'_>, repository: &str, project: &str) -> Result<()> {
    tx.execute(
        "UPDATE left_projects SET now_in = NULL WHERE repository_id = ?1 AND project_id = ?2",
        params![repository, project],
    )?;
    Ok(())
}

fn is_told(tx: &Transaction<'_>, repository: &str, project: &str, now_in: &str) -> Result<bool> {
    Ok(tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM left_projects
           WHERE repository_id = ?1 AND project_id = ?2 AND now_in = ?3)",
        params![repository, project, now_in],
        |r| r.get(0),
    )?)
}

/// The folder name `folder` is no project's any more: nobody else gets it, because a running agent
/// may still write there. `joined`: the project it became part of ([`FolderGone::Joined`]); else
/// it went with nothing in it ([`FolderGone::Cleared`]), and `left_by` is of whom that is told.
fn folder_gone(
    tx: &Transaction<'_>,
    folder: &str,
    joined: Option<&str>,
    left_by: Option<&str>,
) -> Result<()> {
    let how = match joined {
        Some(_) => FolderGone::Joined,
        None => FolderGone::Cleared,
    };
    tx.execute(
        "INSERT INTO gone_folders (folder, how, project_id, repository_id) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (folder) DO UPDATE SET how = excluded.how, project_id = excluded.project_id,
           repository_id = excluded.repository_id",
        params![folder, how.as_str(), joined, left_by],
    )?;
    Ok(())
}

/// The project `id` goes from this machine: the one place where its row is deleted.
///
/// `name_stays`: its folder name is given to nobody ([`folder_gone`]). The folders of the projects
/// that became part of it are nobody's from now on in any case: what is written there later was for
/// a project that is gone, so nobody said where it may go.
pub(crate) fn remove(tx: &Transaction<'_>, id: &str, name_stays: bool) -> Result<bool> {
    let Some(p) = find(tx, id)? else {
        return Ok(false);
    };
    let repository: Option<String> = tx.query_row(
        "SELECT coalesce(
           (SELECT min(repository_id) FROM project_repositories WHERE project_id = ?1),
           (SELECT min(repository_id) FROM left_projects WHERE project_id = ?1))",
        [id],
        |r| r.get(0),
    )?;
    tx.execute(
        "UPDATE gone_folders SET how = ?2, project_id = NULL, repository_id = ?3
          WHERE project_id = ?1",
        params![id, FolderGone::Cleared.as_str(), repository],
    )?;
    if name_stays {
        folder_gone(tx, &p.folder, None, repository.as_deref())?;
    }
    tx.execute("DELETE FROM projects WHERE id = ?1", [id])?;
    Ok(true)
}

/// `from` becomes part of `to` ([`Store::adopt_project`]), before its rows move: its repositories
/// hear the other folder, and what was left for it is left for `to`.
pub(crate) fn becomes_part_of(tx: &Transaction<'_>, from: &str, to: &str) -> Result<()> {
    let repositories: Vec<String> = {
        let mut stmt = tx.prepare_cached(
            "SELECT repository_id FROM project_repositories WHERE project_id = ?1",
        )?;
        stmt.query_map([from], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?
    };
    for repository in &repositories {
        tell_again(tx, repository)?;
    }
    // Its files are in `to` from now on: nobody left them behind. Nor did a repository leave `to`
    // that comes back to it now, or stay in it while its team has it in `from`.
    tx.execute("DELETE FROM left_projects WHERE project_id = ?1", [from])?;
    tx.execute(
        "DELETE FROM left_projects
          WHERE project_id = ?2
            AND (now_in = ?1 OR repository_id IN (SELECT repository_id FROM project_repositories
                                                   WHERE project_id = ?1))",
        params![from, to],
    )?;
    tx.execute(
        "UPDATE left_projects SET now_in = ?2 WHERE now_in = ?1",
        params![from, to],
    )?;
    tx.execute(
        "UPDATE gone_folders SET project_id = ?2 WHERE project_id = ?1",
        params![from, to],
    )?;
    let (p, target) = (get(tx, from)?, get(tx, to)?);
    if p.folder != target.folder {
        folder_gone(tx, &p.folder, Some(to), None)?;
    }
    Ok(())
}

/// Whether `team` is the person's own workspace, which nobody else is in.
pub(crate) fn is_own_workspace(tx: &Transaction<'_>, team: &str) -> Result<bool> {
    Ok(tx
        .query_row("SELECT is_personal FROM teams WHERE id = ?1", [team], |r| {
            r.get::<_, i64>(0)
        })
        .optional()?
        == Some(1))
}

/// The project rondun made for `repository` and nobody else is in, with home `home`.
fn own_of(tx: &Transaction<'_>, repository: &str, home: Home) -> Result<Option<String>> {
    Ok(tx
        .query_row(
            "SELECT p.id FROM projects p JOIN project_repositories r ON r.project_id = p.id
              WHERE r.repository_id = ?1 AND r.placed_by = ?2 AND p.home = ?3
                AND NOT EXISTS (SELECT 1 FROM project_repositories o
                                 WHERE o.project_id = p.id AND o.repository_id <> ?1)",
            params![repository, PlacedBy::Rondun.as_str(), home.as_str()],
            |r| r.get(0),
        )
        .optional()?)
}

/// A repository rondun saw for the first time a moment ago goes to `team`, the person's own
/// workspace: so does the project rondun made for it before that was known, with what an agent
/// saved in it since. The server then says which project it is, as for one that is made later
/// ([`Store::ensure_project`]). A project from before it was recorded who made it stays here.
pub(crate) fn goes_along(tx: &Transaction<'_>, repository: &str, team: &str) -> Result<()> {
    if let Some(project) = own_of(tx, repository, Home::Machine)? {
        home_move(tx, &project, ProjectHomeMove::Share, Some(team))?;
    }
    Ok(())
}

/// The repository doesn't go to the team after all: neither does the project on its way with it.
pub(crate) fn comes_back(tx: &Transaction<'_>, repository: &str) -> Result<()> {
    if let Some(project) = own_of(tx, repository, Home::Joining)? {
        home_move(tx, &project, ProjectHomeMove::JoinRefused, None)?;
    }
    Ok(())
}

fn link_of(tx: &Transaction<'_>, repository: &str, now: Millis) -> Result<ProjectLink> {
    let repo = crate::repositories::get(tx, repository)?;
    let has_teams = tx
        .prepare_cached("SELECT EXISTS (SELECT 1 FROM teams)")?
        .query_row([], |r| r.get(0))?;
    let (placed_at, elsewhere): (Option<i64>, bool) = tx
        .prepare_cached(
            "SELECT placed_at, EXISTS (SELECT 1 FROM left_projects l
                              WHERE l.repository_id = pr.repository_id
                                AND l.project_id = pr.project_id)
               FROM project_repositories pr WHERE repository_id = ?1",
        )?
        .query_row([repository], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?
        .unwrap_or_default();
    let project = of_repository(tx, repository)?.map(|p| p.home);
    // Without a time it is from before anybody could ask: not looked up.
    let since: Option<i64> = if repo.placing {
        tx.prepare_cached("SELECT min(first_seen_at) FROM checkouts WHERE repository_id = ?1")?
            .query_row([repository], |r| r.get(0))?
    } else if project.is_some() {
        placed_at
    } else {
        tx.prepare_cached("SELECT max(at) FROM outbox WHERE repository_id = ?1 AND kind = 'join'")?
            .query_row([repository], |r| r.get(0))?
    };
    let facts = LinkFacts {
        has_teams,
        placing: repo.placing,
        repository: repo.home,
        project,
        elsewhere,
        since: Millis(since.unwrap_or_default()),
    };
    Ok(project_link(&facts, now))
}

/// Whether a project here is about to become `view`, as far as this machine can tell: it is
/// joining `view`'s team with a repository that `view` has, or it has the folder `view` would get
/// and is still looked up. The answer brings `view`, in the folder the agents know.
pub(crate) fn comes_with_a_join(
    tx: &Transaction<'_>,
    view: &ProjectView,
    now: Millis,
) -> Result<bool> {
    let mut stmt = tx.prepare_cached(
        "SELECT r.id, r.team_id, r.team_repository_id, p.home, p.team_id, p.folder
           FROM projects p
           JOIN project_repositories pr ON pr.project_id = p.id
           JOIN repositories r ON r.id = pr.repository_id
          WHERE p.home IN ('machine', 'joining')",
    )?;
    let team = Some(view.team.as_str());
    let name = name_from(&view.name);
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let of = |n: usize| r.get::<_, Option<String>>(n);
        let (its_team, there, home, joins, folder) = (of(1)?, of(2)?, of(3)?, of(4)?, of(5)?);
        let is_its = its_team.as_deref() == team
            && there.is_some_and(|there| view.repositories.iter().any(|v| v.id.as_str() == there));
        if home.as_deref() == Some(Home::Joining.as_str()) && joins.as_deref() == team && is_its {
            return Ok(true);
        }
        let repository: String = r.get(0)?;
        if folder.as_deref() == Some(name.as_str())
            && link_of(tx, &repository, now)? == ProjectLink::LookedUp
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Projects of this machine with nothing left in them that a repository left (`left_projects`). A
/// file that is gone from the disk and that no server ever had is nothing: its row goes too.
const LEFT_EMPTY: &str = "id = ?1 AND home = 'machine'
   AND EXISTS (SELECT 1 FROM left_projects WHERE project_id = ?1)
   AND NOT EXISTS (SELECT 1 FROM project_repositories WHERE project_id = ?1)
   AND NOT EXISTS (SELECT 1 FROM project_files WHERE project_id = ?1
                      AND NOT (disk = 'gone' AND head_version = 0 AND write_id IS NULL))
   AND NOT EXISTS (SELECT 1 FROM project_shortcuts WHERE source_project_id = ?1)";

/// A repository of this machine and the project it is in here.
struct Here {
    project: ProjectRow,
    placed: PlacedBy,
    named_after_it: bool,
    /// Files in it now.
    has_files: bool,
    /// Nothing was ever in it (no row, no file on disk), no other repository is in it, and nothing
    /// shows it.
    is_blank: bool,
}

fn here(tx: &Transaction<'_>, repository: &str, on_disk: OnDisk<'_>) -> Result<Option<Here>> {
    let Some(project) = of_repository(tx, repository)? else {
        return Ok(None);
    };
    let repo = crate::repositories::get(tx, repository)?;
    let (placed, present, used): (String, bool, bool) = tx.query_row(
        "SELECT placed_by,
                EXISTS (SELECT 1 FROM project_files WHERE project_id = ?2 AND disk = 'present'),
                EXISTS (SELECT 1 FROM project_files WHERE project_id = ?2)
                  OR EXISTS (SELECT 1 FROM project_shortcuts WHERE source_project_id = ?2)
                  OR EXISTS (SELECT 1 FROM project_repositories
                              WHERE project_id = ?2 AND repository_id <> ?1)
           FROM project_repositories WHERE repository_id = ?1",
        params![repository, project.id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let has_files = present || on_disk(&project);
    Ok(Some(Here {
        placed: word(&placed)?,
        named_after_it: project.name == name_from(&repo.name),
        has_files,
        is_blank: !has_files && !used,
        project,
    }))
}

impl Here {
    fn is_rondun_s(&self) -> bool {
        match self.placed {
            PlacedBy::Rondun => true,
            PlacedBy::Unknown => self.named_after_it,
            PlacedBy::Person => false,
        }
    }

    /// Nobody misses it.
    fn is_spare(&self) -> bool {
        self.project.home == Home::Machine && self.is_blank && self.is_rondun_s()
    }

    /// Whether the folder this project has is the one `view` would get.
    fn has_the_folder_of(&self, tx: &Transaction<'_>, view: &ProjectView) -> Result<bool> {
        let name = name_from(&view.name);
        if self.project.folder == name {
            return Ok(true);
        }
        // `app-2` will do when `app` is another project's.
        let next = (2..100).any(|n| next_name(&name, n) == self.project.folder);
        Ok(next
            && tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM projects WHERE folder = ?1)",
                [&name],
                |r| r.get::<_, bool>(0),
            )?)
    }
}

/// What to do for `repository`, which `view` has and this machine has elsewhere. `None`: it is in
/// place, `view` isn't its project, a person removed `view` from this machine, or `view` is on its
/// way out.
///
/// Only the repository's own id on the server counts. A name or a folder says nothing: two
/// repositories can have the same.
fn out_of_place(
    tx: &Transaction<'_>,
    repository: &str,
    view: &ProjectView,
    on_disk: OnDisk<'_>,
) -> Result<Option<(Option<Here>, Elsewhere)>> {
    let repo = crate::repositories::get(tx, repository)?;
    let there = repo.team_repository_id.as_deref();
    let is_its = view
        .repositories
        .iter()
        .any(|r| Some(r.id.as_str()) == there);
    if repo.home != Home::Team || repo.team_id.as_deref() != Some(view.team.as_str()) || !is_its {
        return Ok(None);
    }
    let removed: bool = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM removed_projects WHERE id = ?1)",
        [view.id.as_str()],
        |r| r.get(0),
    )?;
    if removed || find(tx, view.id.as_str())?.is_some_and(|t| t.home != Home::Team) {
        return Ok(None);
    }
    let Some(here) = here(tx, repository, on_disk)? else {
        return Ok(Some((None, Elsewhere::Goes)));
    };
    if here.project.id == view.id.as_str() {
        return Ok(None);
    }
    let what = team_has_it_elsewhere(&HereFacts {
        home: here.project.home,
        placed: here.placed,
        named_after_it: here.named_after_it,
        has_files: here.has_files,
    });
    let known = what == Elsewhere::StaysTold
        && is_told(tx, repository, &here.project.id, view.id.as_str())?;
    if what == Elsewhere::Stays || known {
        return Ok(None);
    }
    Ok(Some((Some(here), what)))
}

/// The project `repository` has under the key it had before ([`Store::became`]), put on it now, if
/// it can be in that one and is in none.
pub(crate) fn formers_project(
    tx: &Transaction<'_>,
    repository: &str,
) -> Result<Option<ProjectRow>> {
    let formers: Vec<String> = {
        let mut stmt =
            tx.prepare_cached("SELECT id FROM repositories WHERE became = ?1 ORDER BY id")?;
        stmt.query_map([repository], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?
    };
    for former in formers {
        // Nothing is in the new one, so nobody has to look at the disk.
        bring_together(tx, &former, &|_| true)?;
        if let Some(p) = of_repository(tx, repository)? {
            return Ok(Some(p));
        }
    }
    Ok(None)
}

/// One side of [`rules::project::one_project`]: `repository`'s project. `takes_other`: whether it
/// takes the other one when it is a project of this team.
fn side(
    tx: &Transaction<'_>,
    repository: &str,
    takes_other: impl FnOnce(Option<&str>) -> bool,
    on_disk: OnDisk<'_>,
) -> Result<Option<(String, KeySide)>> {
    let Some(here) = here(tx, repository, on_disk)? else {
        return Ok(None);
    };
    let p = &here.project;
    let side = KeySide {
        home: p.home,
        is_spare: here.is_spare(),
        takes_the_other: p.home == Home::Machine
            || (p.home == Home::Team && takes_other(p.team_id.as_deref())),
    };
    Ok(Some((p.id.clone(), side)))
}

fn bring_together(tx: &Transaction<'_>, former: &str, on_disk: OnDisk<'_>) -> Result<bool> {
    let former_row = crate::repositories::get(tx, former)?;
    let Some(now) = former_row.became.clone() else {
        return Ok(false);
    };
    let now_row = crate::repositories::get(tx, &now)?;
    let is_in = |r: &crate::RepositoryRow, team: Option<&str>| {
        r.home == Home::Team && r.team_id.as_deref() == team
    };
    let formers = side(tx, former, |team| is_in(&now_row, team), on_disk)?;
    // Nobody works under the old key any more: when that is of this machine only, there is
    // nothing of it that could go to a team.
    let takes_former =
        |team: Option<&str>| is_in(&former_row, team) || former_row.home == Home::Machine;
    let nows = side(tx, &now, takes_former, on_disk)?;
    let same = |a: &Option<(String, KeySide)>, b: &Option<(String, KeySide)>| match (a, b) {
        (Some((a, _)), Some((b, _))) => a == b,
        _ => false,
    };
    if same(&formers, &nows) {
        return Ok(false);
    }
    let what = one_project(
        formers.as_ref().map(|(_, s)| s),
        nows.as_ref().map(|(_, s)| s),
    );
    match (what, formers, nows) {
        (OneProject::NowIntoFormers, Some((to, _)), _) => {
            move_into(tx, &now, &to)?;
            Ok(true)
        }
        (OneProject::FormerIntoNows, _, Some((to, _))) => {
            move_into(tx, former, &to)?;
            Ok(true)
        }
        (OneProject::Told, Some((old, _)), Some((to, _))) => {
            let news = !is_told(tx, former, &old, &to)?;
            record_told(tx, former, &old, &to)?;
            Ok(news)
        }
        _ => Ok(false),
    }
}

fn has_git_data(tx: &Transaction<'_>, repository: &str, at: i64) -> Result<bool> {
    Ok(tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM checkouts WHERE repository_id = ?1 AND git_made_at = ?2)",
        params![repository, at],
        |r| r.get(0),
    )?)
}

impl Store {
    /// Where `repository` stands with its project now ([`rules::project::project_link`]): whether
    /// its folder can be named.
    pub fn project_link(&mut self, repository: &str, now: Millis) -> Result<ProjectLink> {
        self.read(now, |tx| link_of(tx, repository, now))
    }

    /// The repositories of this machine that `view`'s server has in it, and for which
    /// [`Store::into_the_teams`] has something to do. A look only: nearly always there is none.
    pub fn out_of_place(&mut self, view: &ProjectView) -> Result<Vec<String>> {
        self.read(Millis::ZERO, |tx| {
            let here: Vec<String> = {
                let mut stmt = tx.prepare_cached(
                    "SELECT r.id FROM repositories r
                       LEFT JOIN project_repositories pr ON pr.repository_id = r.id
                       LEFT JOIN projects p ON p.id = pr.project_id
                      WHERE r.team_id = ?1 AND r.team_repository_id IS NOT NULL
                        AND coalesce(p.home, 'machine') = 'machine'
                      ORDER BY r.id",
                )?;
                stmt.query_map([view.team.as_str()], |r| r.get(0))?
                    .collect::<rusqlite::Result<_>>()?
            };
            let mut out = Vec::new();
            for repository in here {
                if out_of_place(tx, &repository, view, &|_| false)?.is_some() {
                    out.push(repository);
                }
            }
            Ok(out)
        })
    }

    /// Puts `repository` into `view`, the project its team's server has it in, which this machine
    /// keeps and follows from now on: one write. A project of this machine it leaves keeps its
    /// files ([`Store::left_by`]). One a person chose it doesn't leave: then it is only recorded
    /// that the team has it in `view`.
    ///
    /// `in_use` for `view`'s folder, when it has none here yet.
    pub fn into_the_teams(
        &mut self,
        repository: &str,
        view: &ProjectView,
        on_disk: OnDisk<'_>,
        in_use: InUse<'_>,
    ) -> Result<IntoTeams> {
        rules::project::check_name(&view.name)?;
        let (id, team) = (view.id.as_str(), view.team.as_str());
        self.write(Millis::ZERO, |tx| {
            let Some((here, what)) = out_of_place(tx, repository, view, on_disk)? else {
                return Ok(IntoTeams::InPlace);
            };
            let is_new = find(tx, id)?.is_none();
            if let Some(here) = &here
                && is_new
                && what == Elsewhere::Goes
                && here.is_spare()
                && here.has_the_folder_of(tx, view)?
            {
                // No second folder, not even for a while.
                adopt(tx, &here.project.id, id)?;
                home_move(tx, id, ProjectHomeMove::Share, Some(team))?;
                home_move(tx, id, ProjectHomeMove::Joined, None)?;
                tx.execute(
                    "UPDATE projects SET name = ?2, follow = ?3 WHERE id = ?1",
                    params![id, view.name, Follow::On.as_str()],
                )?;
                put_by(tx, repository, id, PlacedBy::Rondun)?;
                return Ok(IntoTeams::SameFolder);
            }
            if is_new {
                insert_seen(tx, view, in_use)?;
            }
            if what == Elsewhere::StaysTold {
                if let Some(here) = &here {
                    record_told(tx, repository, &here.project.id, id)?;
                }
                return Ok(IntoTeams::StaysTold);
            }
            tx.execute(
                "UPDATE projects SET follow = ?2 WHERE id = ?1",
                params![id, Follow::On.as_str()],
            )?;
            move_into(tx, repository, id)?;
            Ok(IntoTeams::Gone)
        })
    }

    /// Forgets that the team has a repository in `view` which stays in a project of this machine
    /// ([`IntoTeams::StaysTold`]), when `view` doesn't have it any more.
    pub fn no_longer_in(&mut self, view: &ProjectView) -> Result<bool> {
        let stale = |tx: &Transaction<'_>| -> Result<Vec<String>> {
            // One that is told because it has a second key isn't in the list by this one.
            let mut stmt = tx.prepare_cached(
                "SELECT l.repository_id, r.team_repository_id FROM left_projects l
                   JOIN repositories r ON r.id = l.repository_id
                  WHERE l.now_in = ?1 AND r.became IS NULL",
            )?;
            let rows: Vec<(String, Option<String>)> = stmt
                .query_map([view.id.as_str()], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            let has = |there: &Option<String>| {
                view.repositories
                    .iter()
                    .any(|r| Some(r.id.as_str()) == there.as_deref())
            };
            Ok(rows
                .into_iter()
                .filter(|(_, there)| !has(there))
                .map(|(repository, _)| repository)
                .collect())
        };
        if self.read(Millis::ZERO, stale)?.is_empty() {
            return Ok(false);
        }
        self.write(Millis::ZERO, |tx| {
            for repository in stale(tx)? {
                tx.execute(
                    "DELETE FROM left_projects WHERE repository_id = ?1 AND now_in = ?2",
                    params![repository, view.id.as_str()],
                )?;
            }
            Ok(true)
        })
    }

    /// Where a repository of `project` is instead, for a project of this machine whose files
    /// aren't there: the repository left ([`IntoTeams::Gone`]), and then it is where this machine
    /// has it now, or it stays ([`IntoTeams::StaysTold`]). `None` while a repository is in it that
    /// is nowhere else: its files are that one's.
    pub fn now_in(&mut self, project: &str) -> Result<Option<ProjectRow>> {
        self.read(Millis::ZERO, |tx| {
            let there: Option<String> = tx
                .prepare_cached(
                    "SELECT coalesce(l.now_in, now.project_id)
                       FROM left_projects l
                       JOIN projects p ON p.id = l.project_id AND p.home IN ('machine', 'joining')
                       LEFT JOIN project_repositories now
                         ON now.repository_id = l.repository_id AND now.project_id <> l.project_id
                      WHERE l.project_id = ?1
                        AND coalesce(l.now_in, now.project_id) IS NOT NULL
                        AND NOT EXISTS (
                          SELECT 1 FROM project_repositories own
                           WHERE own.project_id = ?1
                             AND NOT EXISTS (SELECT 1 FROM left_projects told
                                              WHERE told.repository_id = own.repository_id
                                                AND told.project_id = ?1))
                      ORDER BY l.repository_id LIMIT 1",
                )?
                .query_row([project], |r| r.get(0))
                .optional()?;
            there.map(|id| get(tx, &id)).transpose()
        })
    }

    /// The repositories that left `project`, a project whose files are only on this machine.
    pub fn left_by(&mut self, project: &str) -> Result<Vec<String>> {
        self.read(Millis::ZERO, |tx| {
            let mut stmt = tx.prepare_cached(
                "SELECT l.repository_id FROM left_projects l JOIN projects p ON p.id = l.project_id
                  WHERE l.project_id = ?1 AND p.home IN ('machine', 'joining')
                  ORDER BY l.repository_id",
            )?;
            let rows = stmt.query_map([project], |r| r.get(0))?;
            Ok(rows.collect::<rusqlite::Result<Vec<String>>>()?)
        })
    }

    /// The repositories whose team took them out of `project`, a project of the team that this
    /// machine still has, for another one.
    pub fn taken_out_of(&mut self, project: &str) -> Result<Vec<String>> {
        self.read(Millis::ZERO, |tx| {
            let mut stmt = tx.prepare_cached(
                "SELECT l.repository_id FROM left_projects l JOIN projects p ON p.id = l.project_id
                  WHERE l.project_id = ?1 AND p.home = 'team' ORDER BY l.repository_id",
            )?;
            let rows = stmt.query_map([project], |r| r.get(0))?;
            Ok(rows.collect::<rusqlite::Result<Vec<String>>>()?)
        })
    }

    /// Whether a repository left `project` and nothing is left in it.
    pub fn is_left_empty(&mut self, project: &str) -> Result<bool> {
        self.read(Millis::ZERO, |tx| {
            Ok(tx
                .prepare_cached(&format!(
                    "SELECT EXISTS (SELECT 1 FROM projects WHERE {LEFT_EMPTY})"
                ))?
                .query_row([project], |r| r.get(0))?)
        })
    }

    /// Forgets `project` if a repository left it and nothing is left in it, as this write finds
    /// it. Its folder name stays taken ([`FolderGone::Cleared`]). Returns whether it did.
    pub fn forget_left(&mut self, project: &str) -> Result<bool> {
        self.write(Millis::ZERO, |tx| {
            let goes: bool = tx.query_row(
                &format!("SELECT EXISTS (SELECT 1 FROM projects WHERE {LEFT_EMPTY})"),
                [project],
                |r| r.get(0),
            )?;
            Ok(goes && remove(tx, project, true)?)
        })
    }

    /// Something was written in `folder`, whose project had gone ([`FolderGone::Cleared`]): it is a
    /// project of this machine again, with the id `id`, which `repositories` left. It keeps the
    /// file, is told and can be shared, and goes again once nothing is in it. Returns whether it
    /// did.
    pub fn written_again(
        &mut self,
        folder: &str,
        repositories: &[String],
        id: &str,
    ) -> Result<bool> {
        self.write(Millis::ZERO, |tx| {
            let was_there = tx.execute(
                "DELETE FROM gone_folders WHERE folder = ?1 AND how = ?2",
                params![folder, FolderGone::Cleared.as_str()],
            )?;
            if was_there == 0 {
                return Ok(false);
            }
            tx.execute(
                "INSERT INTO projects (id, name, folder) VALUES (?1, ?2, ?2)",
                params![id, folder],
            )?;
            for repository in repositories {
                record_left(tx, repository, id)?;
            }
            Ok(true)
        })
    }

    /// The folder names of projects that became part of `project`: what is still written there
    /// belongs to it ([`FolderGone::Joined`]).
    pub fn joined_folders(&mut self, project: &str) -> Result<Vec<String>> {
        self.read(Millis::ZERO, |tx| {
            let mut stmt = tx.prepare_cached(
                "SELECT folder FROM gone_folders WHERE project_id = ?1 AND how = ?2 ORDER BY folder",
            )?;
            let rows = stmt.query_map(params![project, FolderGone::Joined.as_str()], |r| r.get(0))?;
            Ok(rows.collect::<rusqlite::Result<Vec<String>>>()?)
        })
    }

    /// Every folder name that was a project's and is none's now.
    pub fn gone_folders(&mut self) -> Result<Vec<GoneFolder>> {
        self.read(Millis::ZERO, |tx| {
            let mut stmt = tx.prepare_cached(
                "SELECT folder, how, repository_id FROM gone_folders ORDER BY folder",
            )?;
            let mut rows = stmt.query([])?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                out.push(GoneFolder {
                    name: r.get(0)?,
                    how: word(&r.get::<_, String>(1)?)?,
                    left_by: r.get(2)?,
                });
            }
            Ok(out)
        })
    }

    /// Whether `sha256` is the content of a version of the file `path` of `project` that this
    /// machine or the team keeps.
    pub fn keeps_content(&mut self, project: &str, path: &str, sha256: &str) -> Result<bool> {
        self.read(Millis::ZERO, |tx| {
            Ok(tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM project_files
                   WHERE project_id = ?1 AND path = ?2
                     AND (disk_sha256 = ?3 OR base_sha256 = ?3 OR head_sha256 = ?3))
                   OR EXISTS (SELECT 1 FROM project_file_versions v
                                JOIN project_files f ON f.id = v.file_id
                               WHERE f.project_id = ?1 AND f.path = ?2 AND v.sha256 = ?3)",
                params![project, path, sha256],
                |r| r.get(0),
            )?)
        })
    }

    /// The repositories rondun knows by a folder alone (`path:…`), which nothing says yet are
    /// known by an address too, each with every folder it was seen in.
    pub fn formers(&mut self) -> Result<Vec<Former>> {
        self.read(Millis::ZERO, |tx| {
            let mut stmt = tx.prepare_cached(
                "SELECT r.id, r.root_key, c.folder, c.first_seen_at, c.last_seen_at, c.git_made_at
                   FROM repositories r JOIN checkouts c ON c.repository_id = r.id
                  WHERE r.became IS NULL AND r.root_key LIKE 'path:%'
                  ORDER BY r.id, c.folder",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok(Former {
                    repository: r.get(0)?,
                    root_key: r.get(1)?,
                    folder: r.get(2)?,
                    first_seen_at: Millis(r.get(3)?),
                    last_seen_at: Millis(r.get(4)?),
                    git_made_at: r.get(5)?,
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// Records when the git data in `folder` was made, while `repository` has no address: what
    /// tells later whether a repository with one, found there, is the same. The first word stays.
    pub fn git_made_at(&mut self, repository: &str, folder: &str, at: i64) -> Result<()> {
        self.write(Millis::ZERO, |tx| {
            tx.execute(
                "UPDATE checkouts SET git_made_at = ?3
                  WHERE repository_id = ?1 AND folder = ?2 AND git_made_at IS NULL",
                params![repository, folder, at],
            )?;
            Ok(())
        })
    }

    /// Records that `former` is `now`, the same repository with an address. Said once. Returns
    /// whether it was news.
    pub fn became(&mut self, former: &str, now: &str) -> Result<bool> {
        self.write(Millis::ZERO, |tx| {
            let changed = tx.execute(
                "UPDATE repositories SET became = ?2
                  WHERE id = ?1 AND id <> ?2 AND became IS NULL
                    AND EXISTS (SELECT 1 FROM repositories WHERE id = ?2 AND became IS NULL)",
                params![former, now],
            )?;
            Ok(changed > 0)
        })
    }

    /// The repositories that are known by an address too ([`Store::became`]), whose folder may hold
    /// another repository today.
    pub fn known_twice(&mut self) -> Result<Vec<String>> {
        self.read(Millis::ZERO, |tx| {
            let mut stmt = tx.prepare_cached(
                "SELECT id FROM repositories WHERE became IS NOT NULL ORDER BY id",
            )?;
            let rows = stmt.query_map([], |r| r.get(0))?;
            Ok(rows.collect::<rusqlite::Result<Vec<String>>>()?)
        })
    }

    /// Whether git data made at `at` is what `repository` was seen with ([`Store::git_made_at`]).
    pub fn is_its_git_data(&mut self, repository: &str, at: i64) -> Result<bool> {
        self.read(Millis::ZERO, |tx| has_git_data(tx, repository, at))
    }

    /// The folder of `former`, which [`Store::became`] another key, holds a repository without an
    /// address again, and it isn't the same one: its git data, in `folder`, was made at `at`.
    ///
    /// From this write on the row is the second repository's. It is on this machine only and in no
    /// project, so it gets one of its own. What the first had here it has under its address: its
    /// project, and what was left for it. Its checkouts are gone. Returns whether it did: not when
    /// the git data is what was seen before.
    pub fn is_another(
        &mut self,
        former: &str,
        folder: &str,
        at: Option<i64>,
        now: Millis,
    ) -> Result<bool> {
        self.write(now, |tx| {
            let Some(first) = crate::repositories::get(tx, former)?.became else {
                return Ok(false);
            };
            if let Some(at) = at
                && has_git_data(tx, former, at)?
            {
                return Ok(false);
            }
            tx.execute(
                "UPDATE OR IGNORE left_projects SET repository_id = ?2, now_in = NULL
                  WHERE repository_id = ?1",
                params![former, first],
            )?;
            tx.execute(
                "UPDATE gone_folders SET repository_id = ?2 WHERE repository_id = ?1",
                params![former, first],
            )?;
            tx.execute(
                "DELETE FROM left_projects WHERE repository_id = ?1",
                [former],
            )?;
            match (of_repository(tx, former)?, of_repository(tx, &first)?) {
                (Some(old), Some(there)) if old.id != there.id && old.home == Home::Machine => {
                    record_left(tx, &first, &old.id)?;
                }
                (Some(old), None) => move_into(tx, &first, &old.id)?,
                _ => {}
            }
            // What is left where the first one is now was never left behind.
            tx.execute(
                "DELETE FROM left_projects WHERE repository_id = ?1 AND now_in IS NULL
                    AND project_id IN (SELECT project_id FROM project_repositories
                                        WHERE repository_id = ?1)",
                [&first],
            )?;
            for table in ["project_repositories", "project_shortcuts"] {
                tx.execute(
                    &format!("DELETE FROM {table} WHERE repository_id = ?1"),
                    [former],
                )?;
            }
            tx.execute(
                "DELETE FROM checkouts WHERE repository_id = ?2
                    AND folder IN (SELECT folder FROM checkouts WHERE repository_id = ?1)",
                params![former, first],
            )?;
            tx.execute("DELETE FROM checkouts WHERE repository_id = ?1", [former])?;
            tx.execute(
                "INSERT INTO checkouts (repository_id, folder, first_seen_at, last_seen_at,
                   git_made_at) VALUES (?1, ?2, ?3, ?3, ?4)",
                params![former, folder, now.0, at],
            )?;
            let body = api::ErrorBody::from_refusal(&rules::Refusal::new(rules::Code::Stale), None);
            crate::moves::refuse_moves_of(tx, former, &body, now)?;
            crate::team::leave_in(tx, former, None)?;
            tx.execute(
                "UPDATE repositories SET became = NULL, placing = 0, team_copy = NULL,
                   team_copy_answer = NULL WHERE id = ?1",
                [former],
            )?;
            tell_again(tx, former)?;
            Ok(true)
        })
    }

    /// The repositories that are known under a second key and are in another project by that one,
    /// where [`Store::bring_together`] may have something to do.
    pub fn in_two_projects(&mut self) -> Result<Vec<String>> {
        self.read(Millis::ZERO, |tx| {
            let mut stmt = tx.prepare_cached(
                "SELECT f.id FROM repositories f
                   JOIN project_repositories a ON a.repository_id = f.id
                   JOIN project_repositories b ON b.repository_id = f.became
                  WHERE a.project_id <> b.project_id
                    AND NOT EXISTS (SELECT 1 FROM left_projects l WHERE l.repository_id = f.id
                                     AND l.project_id = a.project_id AND l.now_in = b.project_id)
                  ORDER BY f.id",
            )?;
            let rows = stmt.query_map([], |r| r.get(0))?;
            Ok(rows.collect::<rusqlite::Result<Vec<String>>>()?)
        })
    }

    /// Brings the projects of `former` and of the repository it became together, as
    /// [`rules::project::one_project`] decides. Returns whether anything changed.
    pub fn bring_together(&mut self, former: &str, on_disk: OnDisk<'_>) -> Result<bool> {
        self.write(Millis::ZERO, |tx| bring_together(tx, former, on_disk))
    }

    /// Whether `repository` is in `project` because it was there under the key it had before: the
    /// server knows it as another repository, and has to be told.
    pub fn is_with_its_former(&mut self, repository: &str, project: &str) -> Result<bool> {
        self.read(Millis::ZERO, |tx| {
            Ok(tx.query_row(
                "SELECT EXISTS (
                   SELECT 1 FROM repositories f
                     JOIN project_repositories a ON a.repository_id = f.id AND a.project_id = ?2
                     JOIN project_repositories b ON b.repository_id = f.became
                                                AND b.project_id = ?2
                    WHERE f.id = ?1 OR f.became = ?1)",
                params![repository, project],
                |r| r.get(0),
            )?)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::IntoTeams;
    use crate::test_support::{T0, store};
    use crate::{RepositorySpec, Store};
    use api::project::ProjectView;
    use rules::Millis;
    use rules::moves::NewRepositoryStep;
    use rules::project::{FOLDER_LOOKED_UP, Follow, ProjectHomeMove, ProjectLink};
    use rules::repository::Home;

    fn nothing(_: &crate::ProjectRow) -> bool {
        false
    }

    fn free(_: &str) -> bool {
        false
    }

    /// A project of the team `t1` with these repositories in it.
    fn view(id: &str, name: &str, repositories: &[&str]) -> ProjectView {
        let mut v = api::examples::all()
            .into_iter()
            .find(|e| e.name == "project.active")
            .map(|e| e.json)
            .and_then(|json| {
                let inner = json
                    .as_object()
                    .and_then(|o| o.values().find(|v| v.get("seq").is_some()))
                    .cloned();
                serde_json::from_value::<ProjectView>(inner.unwrap_or(json)).ok()
            })
            .unwrap();
        v.id = api::ProjectId::new(id);
        v.team = api::TeamId::new("t1");
        v.name = name.into();
        let one = v.repositories[0].clone();
        v.repositories = repositories
            .iter()
            .map(|id| {
                let mut r = one.clone();
                r.id = api::RepositoryId::new(*id);
                r
            })
            .collect();
        v
    }

    fn known(s: &mut Store, root_key: &str) -> String {
        let name = root_key.rsplit('/').next().unwrap().to_owned();
        let spec = RepositorySpec {
            root_key: root_key.into(),
            name,
        };
        s.ensure_repository(&spec, T0).unwrap().id
    }

    fn into_team(s: &Store, repository: &str, there: &str) {
        s.conn()
            .execute(
                "UPDATE repositories SET home = 'team', team_id = 't1', team_repository_id = ?2,
                   placing = 0 WHERE id = ?1",
                [repository, there],
            )
            .unwrap();
    }

    fn settled(s: &Store, repository: &str) {
        s.conn()
            .execute(
                "UPDATE repositories SET placing = 0 WHERE id = ?1",
                [repository],
            )
            .unwrap();
    }

    /// The person is in the team `t1`: their own workspace, or one with others in it.
    fn in_a_team(s: &Store, own: bool) {
        s.conn()
            .execute(
                "INSERT INTO teams (id, name, role, is_personal, updated_at)
                 VALUES ('t1', 'Team', 'owner', ?1, 0)",
                [own],
            )
            .unwrap();
    }

    fn file(s: &Store, project: &str, path: &str) {
        let mut stmt = s
            .conn()
            .prepare(
                "INSERT INTO project_files (id, project_id, path, path_key, personal, disk,
                   disk_sha256, disk_size, sync, changed_at)
                 VALUES (?1, ?2, ?3, ?3, 0, 'present', ?4, 1, 'pending', 0)",
            )
            .unwrap();
        let id = format!("{project}:{path}");
        stmt.execute([id.as_str(), project, path, &"a".repeat(64)])
            .unwrap();
    }

    /// Every project here as `id folder home`, and the one `repository` is in.
    fn all(s: &mut Store, repository: &str) -> (Vec<String>, String) {
        let projects = s.projects().unwrap();
        let mut rows: Vec<String> = projects
            .iter()
            .map(|p| format!("{} {} {}", p.id, p.folder, p.home))
            .collect();
        rows.sort();
        let of = s.project_of(repository).unwrap().map(|p| p.id);
        (rows, of.unwrap_or_default())
    }

    fn told_at(s: &Store, repository: &str) {
        s.conn()
            .execute(
                "INSERT INTO sessions (id, repository_id, agent, external_id, machine_id, generation,
                   state, started_at, last_event_at, last_event_seq, fresh_until, files_line_at)
                 VALUES (?1, ?1, 'claude-code', ?1, 'm', 1, 'working', 0, 0, 1, 1, 5)",
                [repository],
            )
            .unwrap();
    }

    fn is_told(s: &Store, repository: &str) -> bool {
        s.conn()
            .query_row(
                "SELECT files_line_at IS NOT NULL FROM sessions WHERE repository_id = ?1",
                [repository],
                |r| r.get(0),
            )
            .unwrap()
    }

    /// Nothing was saved in the project of this machine: it becomes the team's, and there never
    /// is a second folder.
    #[test]
    fn an_empty_project_here_becomes_the_teams_in_its_folder() {
        let mut s = store();
        let r = known(&mut s, "github.com/acme/app");
        s.ensure_project(&r, &free, "p-here", T0).unwrap();
        into_team(&s, &r, "s-1");
        let v = view("p-team", "App", &["s-1"]);
        assert_eq!(s.out_of_place(&v).unwrap(), std::slice::from_ref(&r));
        let done = s.into_the_teams(&r, &v, &nothing, &free).unwrap();
        assert_eq!(done, IntoTeams::SameFolder);
        assert_eq!(
            all(&mut s, &r),
            (vec!["p-team app team".into()], "p-team".into())
        );
        let p = s.project("p-team").unwrap();
        assert_eq!((p.name.as_str(), p.follow), ("App", Follow::On));
        assert_eq!(p.team_id.as_deref(), Some("t1"));
        assert!(s.out_of_place(&v).unwrap().is_empty());
        assert_eq!(
            s.into_the_teams(&r, &v, &nothing, &free).unwrap(),
            IntoTeams::InPlace
        );
    }

    /// Files are in the project of this machine: they stay there, and the agents go to the
    /// team's. A running session hears the new folder.
    #[test]
    fn a_project_here_with_files_is_left_with_them() {
        let mut s = store();
        let r = known(&mut s, "github.com/acme/app");
        s.ensure_project(&r, &free, "p-here", T0).unwrap();
        file(&s, "p-here", "plans/a.md");
        into_team(&s, &r, "s-1");
        told_at(&s, &r);
        let v = view("p-team", "app", &["s-1"]);
        let done = s.into_the_teams(&r, &v, &nothing, &free).unwrap();
        assert_eq!(done, IntoTeams::Gone);
        let (projects, of) = all(&mut s, &r);
        assert_eq!(projects, ["p-here app machine", "p-team app-2 team"]);
        assert_eq!(of, "p-team");
        assert_eq!(s.files("p-here").unwrap().len(), 1);
        assert!(s.files("p-team").unwrap().is_empty(), "nothing was shared");
        assert_eq!(s.now_in("p-here").unwrap().unwrap().id, "p-team");
        assert_eq!(s.left_by("p-here").unwrap(), std::slice::from_ref(&r));
        assert!(!is_told(&s, &r), "it is told the new folder");
        assert!(!s.forget_left("p-here").unwrap(), "it isn't empty");
        // Files that only the disk knows count too.
        let web = known(&mut s, "github.com/acme/web");
        s.ensure_project(&web, &free, "p-web", T0).unwrap();
        into_team(&s, &web, "s-2");
        let v = view("p-web-team", "web", &["s-2"]);
        let done = s.into_the_teams(&web, &v, &|_| true, &free).unwrap();
        assert_eq!(done, IntoTeams::Gone);
        assert_eq!(s.project("p-web").unwrap().home, Home::Machine);
    }

    /// The store of an older program doesn't say who chose. A project with the repository's own
    /// name was rondun's; one with another name and files counts as a person's.
    #[test]
    fn a_project_from_before_it_was_recorded_goes_by_its_name() {
        let mut s = store();
        let older = "INSERT INTO project_repositories (repository_id, project_id) VALUES (?1, ?2)";
        let mut done = Vec::new();
        for (n, name) in ["app", "Notes"].into_iter().enumerate() {
            let r = known(&mut s, &format!("github.com/acme-{n}/app"));
            let (here, team, there) = (format!("p-{n}"), format!("t-{n}"), format!("s-{n}"));
            s.create_project(&here, name, &format!("folder-{n}"))
                .unwrap();
            s.conn().execute(older, [r.as_str(), &here]).unwrap();
            file(&s, &here, "a.md");
            into_team(&s, &r, &there);
            let v = view(&team, "app", &[&there]);
            done.push(s.into_the_teams(&r, &v, &nothing, &free).unwrap());
        }
        assert_eq!(done, [IntoTeams::Gone, IntoTeams::StaysTold]);
    }

    #[test]
    fn a_persons_project_stays_and_they_are_told_once() {
        let mut s = store();
        let r = known(&mut s, "github.com/acme/app");
        s.repository_into(&r, "p-mine", Some("Mine"), &free, None)
            .unwrap();
        into_team(&s, &r, "s-1");
        settled(&s, &r);
        in_a_team(&s, false);
        let v = view("p-team", "app", &["s-1"]);
        assert_eq!(s.project_link(&r, T0).unwrap(), ProjectLink::Here);
        assert_eq!(s.out_of_place(&v).unwrap(), std::slice::from_ref(&r));
        let done = s.into_the_teams(&r, &v, &nothing, &free).unwrap();
        assert_eq!(done, IntoTeams::StaysTold);
        assert_eq!(s.project_of(&r).unwrap().unwrap().id, "p-mine");
        assert_eq!(s.now_in("p-mine").unwrap().unwrap().id, "p-team");
        assert_eq!(s.project_link(&r, T0).unwrap(), ProjectLink::Elsewhere);
        assert!(s.out_of_place(&v).unwrap().is_empty(), "said once");
        // Somebody takes it out of that project on the server.
        assert!(!s.no_longer_in(&v).unwrap());
        assert!(s.no_longer_in(&view("p-team", "app", &[])).unwrap());
        assert_eq!(s.now_in("p-mine").unwrap(), None);
        assert_eq!(s.project_link(&r, T0).unwrap(), ProjectLink::Here);
        // They put it in the team's themselves.
        s.repository_into(&r, "p-team", None, &free, Some("p-mine"))
            .unwrap();
        assert!(s.out_of_place(&v).unwrap().is_empty());
    }

    /// Only the repository's own id on the server counts: another one with the same name, in
    /// another team, on this machine only or unknown to the server, is let be.
    #[test]
    fn a_repository_of_the_same_name_is_let_be() {
        let mut s = store();
        let ours = known(&mut s, "github.com/acme/app");
        let theirs = known(&mut s, "github.com/other/app");
        let alone = known(&mut s, "path:/home/app");
        for (r, id) in [(&ours, "p-1"), (&theirs, "p-2"), (&alone, "p-3")] {
            s.ensure_project(r, &free, id, T0).unwrap();
        }
        into_team(&s, &ours, "s-1");
        into_team(&s, &theirs, "s-2");
        let v = view("p-team", "app", &["s-1"]);
        assert_eq!(s.out_of_place(&v).unwrap(), std::slice::from_ref(&ours));
        for r in [&theirs, &alone] {
            let done = s.into_the_teams(r, &v, &nothing, &free).unwrap();
            assert_eq!(done, IntoTeams::InPlace);
        }
        // The same id in another team is another repository.
        let mut of_another = v.clone();
        of_another.team = api::TeamId::new("t2");
        assert!(s.out_of_place(&of_another).unwrap().is_empty());
        s.into_the_teams(&ours, &v, &nothing, &free).unwrap();
        assert_eq!(s.project_of(&theirs).unwrap().unwrap().id, "p-2");
        assert_eq!(s.project_of(&alone).unwrap().unwrap().id, "p-3");
    }

    #[test]
    fn a_team_project_that_was_removed_here_or_is_leaving_takes_nothing() {
        let mut s = store();
        let r = known(&mut s, "github.com/acme/app");
        s.ensure_project(&r, &free, "p-here", T0).unwrap();
        into_team(&s, &r, "s-1");
        let v = view("p-team", "app", &["s-1"]);
        s.seen_project(&v, &free).unwrap();
        s.project_home("p-team", ProjectHomeMove::Leave, None)
            .unwrap();
        assert!(s.out_of_place(&v).unwrap().is_empty());
        s.delete_project("p-team").unwrap();
        assert!(s.out_of_place(&v).unwrap().is_empty());
        let done = s.into_the_teams(&r, &v, &nothing, &free).unwrap();
        assert_eq!(done, IntoTeams::InPlace);
        assert!(s.project("p-team").is_err());
    }

    /// Two repositories in one project of this machine, and the team has one of them elsewhere.
    #[test]
    fn a_project_another_repository_is_in_stays_its_project() {
        let mut s = store();
        let app = known(&mut s, "github.com/acme/app");
        let web = known(&mut s, "github.com/acme/web");
        s.ensure_project(&app, &free, "p-here", T0).unwrap();
        s.repository_into(&web, "p-here", None, &free, None)
            .unwrap();
        into_team(&s, &app, "s-1");
        let v = view("p-team", "app", &["s-1"]);
        let done = s.into_the_teams(&app, &v, &nothing, &free).unwrap();
        assert_eq!(done, IntoTeams::Gone);
        assert_eq!(s.project_of(&web).unwrap().unwrap().id, "p-here");
        assert!(!s.forget_left("p-here").unwrap());
        assert_eq!(s.now_in("p-here").unwrap(), None, "its files are web's");
    }

    /// The empty folder of a project that was left goes, and nobody else gets its name: an agent
    /// that was told it may write there again.
    #[test]
    fn the_name_of_a_folder_that_went_is_given_to_nobody() {
        let mut s = store();
        let r = known(&mut s, "github.com/acme/app");
        s.ensure_project(&r, &free, "p-here", T0).unwrap();
        into_team(&s, &r, "s-1");
        let v = view("p-team", "Shop", &["s-1"]);
        let done = s.into_the_teams(&r, &v, &nothing, &free).unwrap();
        assert_eq!(done, IntoTeams::Gone, "the team's has another name");
        assert!(s.is_left_empty("p-here").unwrap());
        assert!(s.forget_left("p-here").unwrap());
        assert!(!s.forget_left("p-here").unwrap());
        assert_eq!(all(&mut s, &r).0, ["p-team shop team"]);
        let other = known(&mut s, "github.com/other/app");
        let p = s.ensure_project(&other, &free, "p-other", T0).unwrap();
        assert_eq!(p.folder, "app-2");
        assert!(s.joined_folders("p-team").unwrap().is_empty());
        assert_eq!(s.gone_folders().unwrap().len(), 1);
    }

    /// A project that joined another: what is still written in its old folder belongs to that one.
    /// Something was written in that folder: it is a project again, once, and goes again when it is
    /// empty.
    #[test]
    fn a_folder_that_went_and_is_written_in_is_a_project_again() {
        let mut s = store();
        let r = known(&mut s, "path:/work/app");
        settled(&s, &r);
        s.ensure_project(&r, &free, "p-own", T0).unwrap();
        into_team(&s, &r, "s-1");
        let v = view("p-team", "shop", &["s-1"]);
        s.into_the_teams(&r, &v, &|_| true, &free).unwrap();
        assert!(s.forget_left("p-own").unwrap());
        let left = [r.clone()];
        assert!(!s.written_again("shop", &left, "p-no").unwrap());
        assert!(s.written_again("app", &left, "p-back").unwrap());
        assert!(!s.written_again("app", &left, "p-twice").unwrap());
        assert_eq!(s.project("p-back").unwrap().folder, "app");
        assert_eq!(s.now_in("p-back").unwrap().unwrap().id, "p-team");
        assert_eq!(s.project_of(&r).unwrap().unwrap().id, "p-team");
        assert!(s.forget_left("p-back").unwrap());
        assert_eq!(s.gone_folders().unwrap().len(), 1);
    }

    /// The team doesn't have the project any more: it is this machine's.
    fn gone_from_the_team(s: &mut Store, project: &str) {
        for mv in [ProjectHomeMove::Leave, ProjectHomeMove::LeftCleared] {
            s.project_home(project, mv, None).unwrap();
        }
    }

    /// Files were left here. The repository goes from project to project of its team, and the ones
    /// it was in go: with each single write the files are told where it is.
    #[test]
    fn what_was_left_is_told_wherever_the_repository_is() {
        let mut s = store();
        let r = known(&mut s, "github.com/acme/app");
        s.ensure_project(&r, &free, "p-here", T0).unwrap();
        file(&s, "p-here", "a.md");
        into_team(&s, &r, "s-1");
        let v = view("p-1", "one", &["s-1"]);
        s.into_the_teams(&r, &v, &nothing, &free).unwrap();
        let told = |s: &mut Store| s.now_in("p-here").unwrap().map(|p| p.id);
        assert_eq!(told(&mut s).as_deref(), Some("p-1"));
        let mut was = "p-1";
        for (n, now) in ["p-2", "p-1", "p-3"].into_iter().enumerate() {
            s.seen_project(&view(now, now, &["s-1"]), &free).unwrap();
            assert_eq!(told(&mut s).as_deref(), Some(was));
            s.set_repository_project(&r, now, Some(was)).unwrap();
            assert_eq!(told(&mut s).as_deref(), Some(now));
            gone_from_the_team(&mut s, was);
            assert_eq!(told(&mut s).as_deref(), Some(now));
            if n == 1 {
                s.delete_project(was).unwrap();
            } else {
                assert!(s.forget_left(was).unwrap());
            }
            assert_eq!(told(&mut s).as_deref(), Some(now));
            assert_eq!(s.left_by("p-here").unwrap(), std::slice::from_ref(&r));
            was = now;
        }
        // Its project here goes, and it gets another one.
        s.delete_project("p-3").unwrap();
        assert_eq!(told(&mut s), None);
        s.ensure_project(&r, &free, "p-new", T0).unwrap();
        assert_eq!(told(&mut s).as_deref(), Some("p-new"));
        assert!(s.project("p-here").is_ok());
        assert_eq!(s.files("p-here").unwrap().len(), 1);
    }

    /// The name of a folder that went is given to no project of a team, also when the project its
    /// repository went to is gone too. What is written there is told where the repository is.
    #[test]
    fn the_name_of_a_folder_that_went_outlives_the_next_project() {
        for removed in [false, true] {
            let mut s = store();
            let r = known(&mut s, "github.com/acme/app");
            s.ensure_project(&r, &free, "p-here", T0).unwrap();
            into_team(&s, &r, "s-1");
            s.into_the_teams(&r, &view("p-1", "one", &["s-1"]), &nothing, &free)
                .unwrap();
            assert!(s.forget_left("p-here").unwrap());
            s.seen_project(&view("p-2", "two", &["s-1"]), &free)
                .unwrap();
            s.set_repository_project(&r, "p-2", Some("p-1")).unwrap();
            gone_from_the_team(&mut s, "p-1");
            if removed {
                s.delete_project("p-1").unwrap();
            } else {
                assert!(s.forget_left("p-1").unwrap());
            }
            let folder = |s: &mut Store, id: &str, name: &str| {
                s.seen_project(&view(id, name, &[]), &free).unwrap().folder
            };
            assert_eq!(folder(&mut s, "p-app", "app"), "app-2");
            let one = if removed { "one" } else { "one-2" };
            assert_eq!(folder(&mut s, "p-one", "one"), one, "a person removed it");
            let left = std::slice::from_ref(&r);
            assert!(s.written_again("app", left, "p-back").unwrap());
            assert_eq!(s.now_in("p-back").unwrap().unwrap().id, "p-2");
        }
    }

    /// A project that another one joined goes. What is still written in the folder of the other
    /// one was for a project that is gone, so nobody may send it anywhere: it is told.
    #[test]
    fn the_folder_of_a_project_that_joined_one_that_goes_is_still_nobodys() {
        for removed in [false, true] {
            let mut s = store();
            let r = known(&mut s, "github.com/acme/app");
            s.ensure_project(&r, &free, "p-here", T0).unwrap();
            into_team(&s, &r, "s-1");
            s.seen_project(&view("p-1", "one", &["s-1"]), &free)
                .unwrap();
            s.adopt_project("p-here", "p-1").unwrap();
            assert_eq!(s.joined_folders("p-1").unwrap(), ["app"]);
            s.seen_project(&view("p-2", "two", &["s-1"]), &free)
                .unwrap();
            s.set_repository_project(&r, "p-2", Some("p-1")).unwrap();
            assert_eq!(s.joined_folders("p-1").unwrap(), ["app"]);
            gone_from_the_team(&mut s, "p-1");
            if removed {
                s.delete_project("p-1").unwrap();
            } else {
                assert!(s.forget_left("p-1").unwrap());
            }
            assert!(s.joined_folders("p-2").unwrap().is_empty());
            let p = s.seen_project(&view("p-app", "app", &[]), &free).unwrap();
            assert_eq!(p.folder, "app-2");
            let left = std::slice::from_ref(&r);
            assert!(s.written_again("app", left, "p-back").unwrap());
            assert_eq!(s.now_in("p-back").unwrap().unwrap().id, "p-2");
        }
    }

    #[test]
    fn a_folder_that_joined_is_remembered() {
        let mut s = store();
        let r = known(&mut s, "github.com/acme/app");
        s.ensure_project(&r, &free, "p-here", T0).unwrap();
        s.seen_project(&view("p-team", "app", &["s-1"]), &free)
            .unwrap();
        told_at(&s, &r);
        s.adopt_project("p-here", "p-team").unwrap();
        assert_eq!(s.joined_folders("p-team").unwrap(), ["app"]);
        assert!(!is_told(&s, &r));
        let other = known(&mut s, "github.com/other/app");
        let p = s.ensure_project(&other, &free, "p-other", T0).unwrap();
        assert_eq!(p.folder, "app-3");
    }

    /// The team's list doesn't bring a project that one of this machine is about to become.
    #[test]
    fn a_project_that_comes_with_a_join_is_not_added_beside_it() {
        let mut s = store();
        let r = known(&mut s, "github.com/acme/app");
        into_team(&s, &r, "s-1");
        let p = s.ensure_project(&r, &free, "p-here", T0).unwrap();
        assert_eq!(p.home, Home::Joining);
        let v = view("p-team", "app", &["s-1"]);
        assert!(!s.discover_project(&v, &free, T0).unwrap());
        assert!(
            s.discover_project(&view("p-2", "app", &["s-2"]), &free, T0)
                .unwrap()
        );
        let answer = api::project::RepositoryProject {
            project: v,
            shortcuts: Vec::new(),
            attached_now: false,
        };
        assert_eq!(s.project_joined("p-here", &answer).unwrap().folder, "app");
    }

    /// The team's list can come before the answer about a new repository, whose project may be the
    /// one in it.
    #[test]
    fn a_folder_that_is_looked_up_is_not_taken_from_its_repository() {
        let mut s = store();
        in_a_team(&s, true);
        let r = known(&mut s, "github.com/acme/app");
        s.record_checkout(&r, "/work/app", T0).unwrap();
        s.ensure_project(&r, &free, "p-here", T0).unwrap();
        let v = view("p-team", "app", &["s-1"]);
        assert!(!s.discover_project(&v, &free, T0).unwrap());
        let web = view("p-web", "web", &["s-2"]);
        assert!(s.discover_project(&web, &free, T0).unwrap());
        // Nobody answers about it: the list goes on.
        let late = T0 + FOLDER_LOOKED_UP;
        assert!(s.discover_project(&v, &free, late).unwrap());
    }

    /// A new repository's folder isn't named before the server was asked, nor for ever.
    #[test]
    fn a_new_repositorys_folder_is_looked_up_for_a_minute_at_most() {
        let mut s = store();
        let r = known(&mut s, "github.com/acme/app");
        s.record_checkout(&r, "/work/app", T0).unwrap();
        let soon = T0 + Millis(3_000);
        let link = |s: &mut Store, at: Millis| s.project_link(&r, at).unwrap();
        assert_eq!(link(&mut s, soon), ProjectLink::Here, "nobody to ask");
        in_a_team(&s, true);
        assert_eq!(link(&mut s, soon), ProjectLink::LookedUp);
        assert_eq!(link(&mut s, T0 + FOLDER_LOOKED_UP), ProjectLink::Here);
        // A project that is made then doesn't start it again.
        let late = T0 + FOLDER_LOOKED_UP;
        s.ensure_project(&r, &free, "p-here", late).unwrap();
        assert_eq!(link(&mut s, late), ProjectLink::Here);
        // The answer: it goes to the person's own workspace, and its project with it.
        let step = NewRepositoryStep::JoinWorkspace;
        s.place_repository(&r, step, Some("t1"), None, late)
            .unwrap();
        let p = s.project("p-here").unwrap();
        assert_eq!((p.home, p.team_id.as_deref()), (Home::Joining, Some("t1")));
        assert_eq!(link(&mut s, late), ProjectLink::LookedUp);
        assert_eq!(link(&mut s, late + FOLDER_LOOKED_UP), ProjectLink::Here);
        // It doesn't go there after all.
        s.leave(&r, late).unwrap();
        let p = s.project("p-here").unwrap();
        assert_eq!((p.home, p.team_id), (Home::Machine, None));
        assert_eq!(link(&mut s, late), ProjectLink::Here);
    }

    /// A repository on its way to the workspace that has no project yet.
    #[test]
    fn a_repository_that_joins_is_looked_up_from_when_it_began() {
        let mut s = store();
        in_a_team(&s, true);
        let r = known(&mut s, "github.com/acme/app");
        s.record_checkout(&r, "/work/app", T0).unwrap();
        let later = T0 + Millis::HOUR;
        let step = NewRepositoryStep::JoinWorkspace;
        s.place_repository(&r, step, Some("t1"), None, later)
            .unwrap();
        assert_eq!(s.project_link(&r, later).unwrap(), ProjectLink::LookedUp);
        let p = s.ensure_project(&r, &free, "p-here", later).unwrap();
        assert_eq!(p.home, Home::Joining, "it goes there with the repository");
    }

    /// The repository got an address after rondun first saw it.
    #[test]
    fn a_repository_that_got_an_address_keeps_its_project() {
        let mut s = store();
        let old = known(&mut s, "path:/work/app");
        s.ensure_project(&old, &free, "p-old", T0).unwrap();
        file(&s, "p-old", "a.md");
        let new = known(&mut s, "github.com/acme/app");
        assert!(s.became(&old, &new).unwrap());
        assert!(!s.became(&old, &new).unwrap(), "said once");
        let p = s.ensure_project(&new, &free, "p-new", T0).unwrap();
        assert_eq!(p.id, "p-old");
        assert_eq!(s.projects().unwrap().len(), 1);
        assert!(s.in_two_projects().unwrap().is_empty());
        assert!(s.formers().unwrap().is_empty());
        assert!(s.is_with_its_former(&new, "p-old").unwrap());
    }

    /// The newer one is in a project of a team that never heard of the older one, which has nothing.
    #[test]
    fn an_empty_older_project_goes_also_beside_a_teams() {
        let mut s = store();
        let old = known(&mut s, "path:/work/app");
        let new = known(&mut s, "github.com/acme/app");
        s.ensure_project(&old, &free, "p-old", T0).unwrap();
        into_team(&s, &new, "s-1");
        let v = view("p-team", "app", &["s-1"]);
        s.into_the_teams(&new, &v, &nothing, &free).unwrap();
        s.became(&old, &new).unwrap();
        assert!(s.bring_together(&old, &nothing).unwrap());
        assert!(s.forget_left("p-old").unwrap());
        assert_eq!(all(&mut s, &old).1, "p-team");
        // One that is in another team stays by itself.
        let older = known(&mut s, "path:/work/web");
        s.ensure_project(&older, &free, "p-web", T0).unwrap();
        into_team(&s, &older, "s-2");
        s.conn()
            .execute(
                "UPDATE repositories SET team_id = 't2' WHERE id = ?1",
                [&older],
            )
            .unwrap();
        s.became(&older, &new).unwrap();
        assert!(!s.bring_together(&older, &nothing).unwrap());
    }

    /// Both keys have a project already: the empty one is left, whichever it is.
    #[test]
    fn two_projects_of_one_repository_become_one() {
        for files_in in [None, Some("p-old"), Some("p-new")] {
            let mut s = store();
            let old = known(&mut s, "path:/work/app");
            let new = known(&mut s, "github.com/acme/app");
            s.ensure_project(&old, &free, "p-old", T0).unwrap();
            s.ensure_project(&new, &free, "p-new", T0).unwrap();
            if let Some(p) = files_in {
                file(&s, p, "a.md");
            }
            s.became(&old, &new).unwrap();
            assert_eq!(s.in_two_projects().unwrap(), std::slice::from_ref(&old));
            assert!(s.bring_together(&old, &nothing).unwrap());
            let stays = files_in.unwrap_or("p-old");
            for r in [&old, &new] {
                assert_eq!(s.project_of(r).unwrap().unwrap().id, stays, "{files_in:?}");
            }
            let goes = if stays == "p-old" { "p-new" } else { "p-old" };
            assert!(s.forget_left(goes).unwrap(), "{files_in:?}");
            assert!(s.in_two_projects().unwrap().is_empty());
        }
    }

    /// Files in both: nothing moves, and the person is told of the older ones.
    #[test]
    fn two_projects_with_files_stay_and_are_told() {
        let mut s = store();
        let old = known(&mut s, "path:/work/app");
        let new = known(&mut s, "github.com/acme/app");
        s.ensure_project(&old, &free, "p-old", T0).unwrap();
        s.ensure_project(&new, &free, "p-new", T0).unwrap();
        file(&s, "p-old", "a.md");
        s.became(&old, &new).unwrap();
        // On disk only.
        assert!(s.bring_together(&old, &|_| true).unwrap());
        assert_eq!(s.project_of(&old).unwrap().unwrap().id, "p-old");
        assert_eq!(s.project_of(&new).unwrap().unwrap().id, "p-new");
        assert_eq!(s.now_in("p-old").unwrap().unwrap().id, "p-new");
        assert!(s.in_two_projects().unwrap().is_empty(), "said once");
        assert!(!s.bring_together(&old, &|_| true).unwrap());
    }

    /// The older one is in a project of the team, the newer one in another team or in none: that
    /// project can't take it.
    #[test]
    fn a_teams_project_takes_only_a_repository_of_its_team() {
        let mut s = store();
        let old = known(&mut s, "path:/work/app");
        let new = known(&mut s, "github.com/acme/app");
        into_team(&s, &old, "s-1");
        let v = view("p-team", "app", &["s-1"]);
        s.into_the_teams(&old, &v, &nothing, &free).unwrap();
        s.became(&old, &new).unwrap();
        settled(&s, &new);
        let p = s.ensure_project(&new, &free, "p-new", T0).unwrap();
        assert_eq!((p.id.as_str(), p.folder.as_str()), ("p-new", "app-2"));
        assert!(!s.bring_together(&old, &nothing).unwrap());
        // Then it joins the team too.
        into_team(&s, &new, "s-2");
        assert!(s.bring_together(&old, &nothing).unwrap());
        assert_eq!(s.project_of(&new).unwrap().unwrap().id, "p-team");
        assert!(s.is_with_its_former(&new, "p-team").unwrap());
        assert!(s.forget_left("p-new").unwrap());
    }

    #[test]
    fn when_the_git_data_was_made_is_noted_once() {
        let mut s = store();
        let r = known(&mut s, "path:/work/app");
        s.record_checkout(&r, "/work/app", T0).unwrap();
        s.git_made_at(&r, "/work/app", 7).unwrap();
        s.git_made_at(&r, "/work/app", 9).unwrap();
        let all = s.formers().unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].git_made_at, Some(7));
        assert_eq!(all[0].first_seen_at, T0);
    }

    /// The folder of a repository that got an address holds another one. It leaves the first one's
    /// project, which the first keeps, and that is done once. The git data that was there before is
    /// no other repository.
    #[test]
    fn another_repository_in_the_folder_leaves_the_firsts_project() {
        let mut s = store();
        let old = known(&mut s, "path:/work/app");
        s.record_checkout(&old, "/work/app", T0).unwrap();
        s.git_made_at(&old, "/work/app", 7).unwrap();
        settled(&s, &old);
        s.ensure_project(&old, &free, "p-old", T0).unwrap();
        let new = known(&mut s, "github.com/acme/app");
        s.record_checkout(&new, "/work/app", T0).unwrap();
        s.became(&old, &new).unwrap();
        into_team(&s, &new, "s-1");
        let v = view("p-team", "app", &["s-1"]);
        s.into_the_teams(&new, &v, &nothing, &free).unwrap();
        assert!(s.bring_together(&old, &nothing).unwrap());
        assert_eq!(s.project_of(&old).unwrap().unwrap().id, "p-team");
        assert_eq!(s.known_twice().unwrap(), std::slice::from_ref(&old));

        assert!(!s.is_another(&old, "/work/app", Some(7), T0).unwrap());
        assert!(s.is_another(&old, "/work/app", Some(9), T0).unwrap());
        assert!(s.project_of(&old).unwrap().is_none());
        assert_eq!(s.project_of(&new).unwrap().unwrap().id, "p-team");
        assert!(s.checkouts(&new, T0).unwrap().is_empty());
        assert!(s.is_its_git_data(&old, 9).unwrap());
        assert!(!s.is_its_git_data(&old, 7).unwrap());
        assert!(s.known_twice().unwrap().is_empty());
        assert!(!s.is_another(&old, "/work/app", Some(11), T0).unwrap());
        settled(&s, &old);
        let own = s.ensure_project(&old, &free, "p-own", T0).unwrap();
        assert_eq!((own.home, own.id.as_str()), (Home::Machine, "p-own"));
    }
}
