//! Projects on this machine (plan 07, 3.2, 3.3, 3.4, 3.8 and 3.9): their home, the project of
//! each repository, shortcuts, the folder's state and whether the machine follows them.
//!
//! Every move is decided by `rules::project`; each write puts the old state in its `WHERE`.

use crate::error::word;
use crate::{Result, Store, StoreError};
use rules::actions::{Actor, Surface};
use rules::people::Role;
use rules::project::{
    FolderMove, FolderState, Follow, PlacedBy, ProjectHomeMove, RepositoryProjectFacts, Scope,
    Sending, SetOutcome, ShortcutMove, ShortcutState, ShortcutStatus, check_prefix, folder_step,
    follow_step, name_from, next_name, project_home_step, set_repository_project, shortcut_status,
    shortcut_step,
};
use rules::repository::Home;
use rules::{ClosedList, Code, Millis, Refusal};
use rusqlite::{OptionalExtension, Row, Transaction, params};

/// How old a project's `last_scan_at` and `last_sync_at` get before they are written again. They
/// say that its passes go on, and nothing is decided by them.
const TIMES_EVERY: Millis = Millis::MINUTE;

/// A project this machine keeps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectRow {
    pub id: String,
    pub name: String,
    pub home: Home,
    pub team_id: Option<String>,
    pub follow: Follow,
    /// This machine reaches it only through shortcuts: its files are pulled, never sent.
    pub read_only: bool,
    /// A name under the projects folder, or a full path (a cloud sandbox).
    pub folder: String,
    pub folder_state: FolderState,
    /// The server's change number this machine is current to.
    pub cursor: i64,
    /// When a scan and a pass with the team last ended, at most a minute and a pass too old.
    pub last_scan_at: Option<Millis>,
    pub last_sync_at: Option<Millis>,
    /// Why sending stopped for the whole project: the refusal, as `{"code","message"}`.
    pub stopped: Option<serde_json::Value>,
    /// Why the team refused the last share, as `{"code","message"}`, while the project is on
    /// this machine only again. Cleared by the next share.
    pub share_refused: Option<serde_json::Value>,
    /// The team server keeps the project's big files in a bucket (its view has `bucket`): a
    /// file over 1 MiB is sent there. Without one such a file stays here, `too_large`.
    pub bucket: bool,
    /// Whether what is new in it goes to its team by itself, read now
    /// ([`rules::project::sending`]). `None`: it isn't in a team.
    pub sending: Option<Sending>,
}

/// A shortcut of a repository of this machine, with its status read now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShortcutRow {
    pub id: String,
    pub repository_id: String,
    pub source_project_id: String,
    pub source_name: String,
    pub prefix: String,
    pub state: ShortcutState,
    pub maker_is_member: bool,
    pub source_live: bool,
    /// From `rules::project::shortcut_status`.
    pub status: ShortcutStatus,
}

fn columns() -> String {
    format!(
        "id, name, home, team_id, follow, read_only, folder, folder_state, cursor, last_scan_at,
         last_sync_at, stopped, share_refused, bucket, sending, {}",
        crate::sending::HAS_ONE_IN_THE_TEAM
    )
}

fn from_row(r: &Row<'_>) -> Result<ProjectRow> {
    let stopped: Option<String> = r.get(11)?;
    let share_refused: Option<String> = r.get(12)?;
    let home: Home = word(&r.get::<_, String>(2)?)?;
    Ok(ProjectRow {
        id: r.get(0)?,
        name: r.get(1)?,
        home,
        team_id: r.get(3)?,
        follow: word(&r.get::<_, String>(4)?)?,
        read_only: r.get::<_, i64>(5)? == 1,
        folder: r.get(6)?,
        folder_state: word(&r.get::<_, String>(7)?)?,
        cursor: r.get(8)?,
        last_scan_at: r.get::<_, Option<i64>>(9)?.map(Millis),
        last_sync_at: r.get::<_, Option<i64>>(10)?.map(Millis),
        stopped: stopped.map(|s| serde_json::from_str(&s)).transpose()?,
        share_refused: share_refused
            .map(|s| serde_json::from_str(&s))
            .transpose()?,
        bucket: r.get::<_, i64>(13)? == 1,
        sending: rules::project::sending(home, word(&r.get::<_, String>(14)?)?, r.get(15)?),
    })
}

const SHORTCUT_COLUMNS: &str = "id, repository_id, source_project_id, source_name, prefix, state, maker_is_member, source_live";

fn shortcut_from_row(r: &Row<'_>) -> Result<ShortcutRow> {
    let state: ShortcutState = word(&r.get::<_, String>(5)?)?;
    let maker_is_member = r.get::<_, i64>(6)? == 1;
    let source_live = r.get::<_, i64>(7)? == 1;
    Ok(ShortcutRow {
        id: r.get(0)?,
        repository_id: r.get(1)?,
        source_project_id: r.get(2)?,
        source_name: r.get(3)?,
        prefix: r.get(4)?,
        state,
        maker_is_member,
        source_live,
        status: shortcut_status(state, maker_is_member, source_live),
    })
}

pub(crate) fn get(tx: &Transaction<'_>, id: &str) -> Result<ProjectRow> {
    find(tx, id)?.ok_or_else(|| Refusal::new(Code::NotFound).into())
}

pub(crate) fn find(tx: &Transaction<'_>, id: &str) -> Result<Option<ProjectRow>> {
    let mut stmt =
        tx.prepare_cached(&format!("SELECT {} FROM projects WHERE id = ?1", columns()))?;
    let mut rows = stmt.query([id])?;
    rows.next()?.map(from_row).transpose()
}

pub(crate) fn of_repository(tx: &Transaction<'_>, repository: &str) -> Result<Option<ProjectRow>> {
    let id: Option<String> = tx
        .prepare_cached("SELECT project_id FROM project_repositories WHERE repository_id = ?1")?
        .query_row([repository], |r| r.get(0))
        .optional()?;
    match id {
        Some(id) => Ok(Some(get(tx, &id)?)),
        None => Ok(None),
    }
}

fn shortcut(tx: &Transaction<'_>, id: &str) -> Result<Option<ShortcutRow>> {
    let mut stmt = tx.prepare_cached(&format!(
        "SELECT {SHORTCUT_COLUMNS} FROM project_shortcuts WHERE id = ?1"
    ))?;
    let mut rows = stmt.query([id])?;
    rows.next()?.map(shortcut_from_row).transpose()
}

/// The person on this machine: the store's own decisions (a local repository's project, a
/// shortcut) are a person's; the command and the app check that no agent asks.
fn person() -> Actor {
    Actor {
        surface: Surface::Command,
        role: Some(Role::Owner),
        is_holders_person: true,
        is_sender: false,
    }
}

pub(crate) fn insert_seen(
    tx: &Transaction<'_>,
    view: &api::project::ProjectView,
    in_use: InUse<'_>,
) -> Result<()> {
    let id = view.id.as_str();
    let folder = free_folder(tx, &name_from(&view.name), in_use)?;
    tx.execute(
        "INSERT INTO projects (id, name, home, team_id, follow, folder)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            id,
            view.name,
            Home::Team.as_str(),
            view.team.as_str(),
            Follow::On.as_str(),
            folder
        ],
    )?;
    Ok(())
}

/// Whether a folder of that name holds files that belong to no project of the store under it: the
/// caller knows the disk.
pub type InUse<'a> = &'a dyn Fn(&str) -> bool;

/// The first free folder for a project named `name`: the name, else `name-2`, `name-3`… The
/// folder of a project that is gone isn't free ([`rules::project::FolderGone`]).
fn free_folder(tx: &Transaction<'_>, name: &str, in_use: InUse<'_>) -> Result<String> {
    for n in 1u32.. {
        let candidate = if n == 1 {
            name.to_owned()
        } else {
            next_name(name, n)
        };
        let taken: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM projects WHERE folder = ?1)
                 OR EXISTS (SELECT 1 FROM gone_folders WHERE folder = ?1)",
            [&candidate],
            |r| r.get(0),
        )?;
        if !taken && !in_use(&candidate) {
            return Ok(candidate);
        }
    }
    unreachable!("some folder is free")
}

/// Moves a project's id to `to`, and every row that names it, in one transaction. SQLite's
/// foreign keys have no `ON UPDATE`, so they are deferred to the commit.
fn rename_project(tx: &Transaction<'_>, from: &str, to: &str) -> Result<()> {
    tx.execute_batch("PRAGMA defer_foreign_keys = ON;")?;
    // Its files are the team's from now on: nobody left them behind.
    tx.execute("DELETE FROM left_projects WHERE project_id = ?1", [from])?;
    tx.execute(
        "UPDATE projects SET id = ?2 WHERE id = ?1",
        params![from, to],
    )?;
    tx.execute(
        "UPDATE project_repositories SET project_id = ?2 WHERE project_id = ?1",
        params![from, to],
    )?;
    tx.execute(
        "UPDATE project_files SET project_id = ?2 WHERE project_id = ?1",
        params![from, to],
    )?;
    tx.execute(
        "UPDATE session_project_access SET project_id = ?2 WHERE project_id = ?1",
        params![from, to],
    )?;
    move_shortcuts(tx, from, to)
}

/// Shortcuts that show `from` show `to` instead. One that would be the second active shortcut
/// of a repository to the same folder of `to` goes: the repository already has it.
fn move_shortcuts(tx: &Transaction<'_>, from: &str, to: &str) -> Result<()> {
    tx.execute(
        "UPDATE OR IGNORE project_shortcuts SET source_project_id = ?2
         WHERE source_project_id = ?1",
        params![from, to],
    )?;
    tx.execute(
        "DELETE FROM project_shortcuts WHERE source_project_id = ?1",
        [from],
    )?;
    Ok(())
}

/// Moves the files and repositories of `from` into the existing project `to`, then deletes
/// `from`. The moved files keep their ids and history, and are new to `to`'s home: they are sent
/// as new files. A path `to` already has is refused, before anything changes, unless it is the
/// same file: then `to`'s stays, and `from`'s keeps its history as a file that is gone.
fn merge_into(tx: &Transaction<'_>, from: &str, to: &str) -> Result<()> {
    let clash: Option<String> = tx
        .query_row(
            "SELECT a.path FROM project_files a JOIN project_files b ON b.path_key = a.path_key
             WHERE a.project_id = ?1 AND b.project_id = ?2
               AND a.disk = 'present' AND b.disk = 'present'
               AND NOT (a.path = b.path AND coalesce(a.disk_sha256 = b.disk_sha256, 0))
             LIMIT 1",
            params![from, to],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(path) = clash {
        return Err(Refusal::with_message(
            Code::Stale,
            format!("Both projects have a file at {path}. Move one of them first."),
        )
        .into());
    }
    crate::project_files::forget_server(tx, from)?;
    crate::project_files::join_waiting(tx, from, to)?;
    crate::sending::becomes_one(tx, from, to)?;
    crate::project_files::yield_twins(tx, from, to)?;
    crate::project_links::becomes_part_of(tx, from, to)?;
    tx.execute(
        "UPDATE project_files SET project_id = ?2 WHERE project_id = ?1",
        params![from, to],
    )?;
    tx.execute(
        "UPDATE project_repositories SET project_id = ?2 WHERE project_id = ?1",
        params![from, to],
    )?;
    crate::sending::settle(tx, to)?;
    crate::team_cache::move_access(tx, from, to)?;
    move_shortcuts(tx, from, to)?;
    // A shortcut shows another project, never the repository's own.
    tx.execute(
        "DELETE FROM project_shortcuts WHERE source_project_id = ?1 AND repository_id IN
           (SELECT repository_id FROM project_repositories WHERE project_id = ?1)",
        [to],
    )?;
    crate::project_links::remove(tx, from, false)?;
    Ok(())
}

pub(crate) fn adopt(tx: &Transaction<'_>, from: &str, to: &str) -> Result<()> {
    if from == to {
        return Ok(());
    }
    get(tx, from)?;
    if find(tx, to)?.is_some() {
        merge_into(tx, from, to)
    } else {
        rename_project(tx, from, to)
    }
}

/// The project `id`, kept here from before, is the one the team's server just named for a project
/// that joins it: it is the team's and followed, whatever it was. Not followed, or this machine's
/// own again after it left the team, nothing in it would ever be sent. What was in it before waits
/// for a yes of its own ([`back_in_team`]): the person's was for the project that joins. One that
/// is being left waits until it is: its files on disk are half way.
fn kept_is_the_teams(tx: &Transaction<'_>, id: &str, team: &str) -> Result<()> {
    match get(tx, id)?.home {
        Home::Machine => back_in_team(tx, id, team)?,
        Home::Leaving => {
            return Err(Refusal::with_message(
                Code::WrongState,
                "The team's project is still being put away on this computer. This goes on when it is.",
            )
            .into());
        }
        from @ (Home::Joining | Home::Team) => {
            tx.execute(
                "UPDATE projects SET home = ?3, team_id = ?4 WHERE id = ?1 AND home = ?2",
                params![
                    id,
                    from.as_str(),
                    project_home_step(from, ProjectHomeMove::Joined)?.as_str(),
                    team
                ],
            )?;
        }
    }
    tx.execute(
        "UPDATE projects SET follow = ?2, share_refused = NULL WHERE id = ?1",
        params![id, Follow::On.as_str()],
    )?;
    Ok(())
}

/// The team has the project `id`, which is only this machine's here
/// ([`ProjectHomeMove::BackInTeam`]): it is the team's again, and followed. The files in it were
/// saved while nobody else could see them, so they wait for a person's yes
/// ([`Store::share_waiting`]).
fn back_in_team(tx: &Transaction<'_>, id: &str, team: &str) -> Result<()> {
    crate::project_files::wait_for_a_yes(tx, id)?;
    home_move(tx, id, ProjectHomeMove::BackInTeam, Some(team))?;
    tx.execute(
        "UPDATE projects SET follow = ?2 WHERE id = ?1",
        params![id, Follow::On.as_str()],
    )?;
    Ok(())
}

/// Runs a home move with the step of `rules`, `WHERE home = <from>`.
pub(crate) fn home_move(
    tx: &Transaction<'_>,
    id: &str,
    mv: ProjectHomeMove,
    team: Option<&str>,
) -> Result<ProjectRow> {
    let p = get(tx, id)?;
    let to = project_home_step(p.home, mv)?;
    if to == p.home {
        return Ok(p);
    }
    let team_id: Option<String> = match mv {
        ProjectHomeMove::Share | ProjectHomeMove::BackInTeam => Some(
            team.ok_or_else(|| {
                Refusal::with_message(Code::BadInput, "Say which team to share it with.")
            })?
            .to_owned(),
        ),
        ProjectHomeMove::JoinRefused | ProjectHomeMove::LeftCleared => None,
        _ => p.team_id.clone(),
    };
    if mv == ProjectHomeMove::LeftCleared {
        crate::project_files::left_cleared(tx, id)?;
    }
    // A share starts afresh: the last refusal is no longer the news.
    let changed = tx.execute(
        "UPDATE projects SET home = ?3, team_id = ?4,
           cursor = CASE WHEN ?3 = 'machine' THEN 0 ELSE cursor END,
           share_refused = CASE WHEN ?5 THEN NULL ELSE share_refused END
         WHERE id = ?1 AND home = ?2",
        params![
            id,
            p.home.as_str(),
            to.as_str(),
            team_id,
            matches!(mv, ProjectHomeMove::Share | ProjectHomeMove::BackInTeam)
        ],
    )?;
    if changed == 0 {
        return Err(Refusal::new(Code::Stale).into());
    }
    match mv {
        // A person's share, or rondun's for a repository that goes to the team too.
        ProjectHomeMove::Share => crate::sending::shared(tx, id)?,
        _ => crate::sending::settle(tx, id)?,
    }
    get(tx, id)
}

/// Puts a repository in the project `to`, as [`Store::set_repository_project`] says. `by`: whose
/// word it is.
fn attach(
    tx: &Transaction<'_>,
    repository: &str,
    to: &str,
    seen: Option<&str>,
    by: PlacedBy,
) -> Result<ProjectRow> {
    let current = of_repository(tx, repository)?;
    let wanted = get(tx, to)?;
    let facts = RepositoryProjectFacts {
        actor: person(),
        current: current.as_ref().map(|p| p.id.clone()),
        wanted_exists: true,
        wanted_same_team: true,
        seen: seen.map(str::to_owned),
    };
    let project = match set_repository_project(&facts, to)? {
        SetOutcome::Same => current.unwrap_or(wanted),
        SetOutcome::Attached => {
            tx.execute(
                "INSERT INTO project_repositories (repository_id, project_id) VALUES (?1, ?2)",
                params![repository, to],
            )?;
            wanted
        }
        SetOutcome::Moved => {
            let changed = tx.execute(
                "UPDATE project_repositories SET project_id = ?2
                 WHERE repository_id = ?1 AND project_id = ?3",
                params![repository, to, seen],
            )?;
            if changed == 0 {
                return Err(Refusal::new(Code::Stale).into());
            }
            crate::project_links::tell_again(tx, repository)?;
            if let Some(old) = &current {
                match by {
                    PlacedBy::Rondun => crate::project_links::record_left(tx, repository, &old.id)?,
                    _ => crate::project_links::told_one_goes(tx, repository, &old.id)?,
                }
            }
            wanted
        }
    };
    if project.id == to {
        crate::project_links::put_by(tx, repository, to, by)?;
    }
    Ok(project)
}

impl Store {
    /// Every project this machine keeps, by name.
    pub fn projects(&mut self) -> Result<Vec<ProjectRow>> {
        self.read(Millis::ZERO, |tx| {
            let mut stmt = tx.prepare_cached(&format!(
                "SELECT {} FROM projects ORDER BY name, id",
                columns()
            ))?;
            let mut rows = stmt.query([])?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                out.push(from_row(r)?);
            }
            Ok(out)
        })
    }

    /// One project.
    pub fn project(&mut self, id: &str) -> Result<ProjectRow> {
        self.read(Millis::ZERO, |tx| get(tx, id))
    }

    /// The project of a repository, if it has one yet.
    pub fn project_of(&mut self, repository: &str) -> Result<Option<ProjectRow>> {
        self.read(Millis::ZERO, |tx| of_repository(tx, repository))
    }

    /// The repository's project, made now if it has none (plan 07, 3.3 on this machine): named
    /// after the repository, home `machine` for a repository of this machine, `joining` (with
    /// the team) for a team's or one on its way to the person's own workspace, whose server then
    /// answers with the project it keeps ([`Store::project_joined`]). Its folder is named after
    /// it; a folder another project has, or `in_use`, gets the next name. Two calls at once make
    /// one project. A repository that has a project under its older key gets that one
    /// ([`Store::became`]).
    pub fn ensure_project(
        &mut self,
        repository: &str,
        in_use: InUse<'_>,
        new_id: &str,
        now: Millis,
    ) -> Result<ProjectRow> {
        self.write(now, |tx| {
            if let Some(p) = of_repository(tx, repository)? {
                return Ok(p);
            }
            if let Some(p) = crate::project_links::formers_project(tx, repository)? {
                return Ok(p);
            }
            let repo = crate::repositories::get(tx, repository)?;
            let (home, team) = match (repo.home, repo.team_id) {
                (Home::Team, Some(team)) => (Home::Joining, Some(team)),
                (Home::Joining, Some(team)) if crate::project_links::is_own_workspace(tx, &team)? => {
                    (Home::Joining, Some(team))
                }
                _ => (Home::Machine, None),
            };
            let name = name_from(&repo.name);
            let folder = free_folder(tx, &name, in_use)?;
            tx.execute(
                "INSERT INTO projects (id, name, home, team_id, folder) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![new_id, name, home.as_str(), team, folder],
            )?;
            tx.execute(
                "INSERT INTO project_repositories (repository_id, project_id, placed_by, placed_at)
                 VALUES (?1, ?2, ?3, ?4)",
                params![repository, new_id, PlacedBy::Rondun.as_str(), now.0],
            )?;
            get(tx, new_id)
        })
    }

    /// The repositories of a project, by id. A `joining` project sends one
    /// `repository_project_set` for each.
    pub fn project_repositories(&mut self, project: &str) -> Result<Vec<String>> {
        self.read(Millis::ZERO, |tx| {
            get(tx, project)?;
            let mut stmt = tx.prepare_cached(
                "SELECT repository_id FROM project_repositories WHERE project_id = ?1
                 ORDER BY repository_id",
            )?;
            let rows = stmt.query_map([project], |r| r.get(0))?;
            Ok(rows.collect::<rusqlite::Result<Vec<String>>>()?)
        })
    }

    /// First sight of a project the team server already has (plan 07, 3.2, `none → team`): a
    /// teammate's project this machine follows, or a shortcut's source. Home `team`, following,
    /// named as the server names it, in the first free folder for that name. The same id
    /// again: the project as this machine keeps it, unchanged.
    pub fn seen_project(
        &mut self,
        view: &api::project::ProjectView,
        in_use: InUse<'_>,
    ) -> Result<ProjectRow> {
        rules::project::check_name(&view.name)?;
        let id = view.id.as_str();
        self.write(Millis::ZERO, |tx| {
            if let Some(p) = find(tx, id)? {
                return Ok(p);
            }
            insert_seen(tx, view, in_use)?;
            get(tx, id)
        })
    }

    /// Add a newly listed project once. A local removal survives later team listings. A project
    /// that one of this machine is about to become isn't added beside it: the join brings it.
    pub fn discover_project(
        &mut self,
        view: &api::project::ProjectView,
        in_use: InUse<'_>,
        now: Millis,
    ) -> Result<bool> {
        rules::project::check_name(&view.name)?;
        let id = view.id.as_str();
        self.write(now, |tx| {
            let known: bool = tx
                .prepare_cached(
                    "SELECT EXISTS (SELECT 1 FROM projects WHERE id = ?1)
                     OR EXISTS (SELECT 1 FROM removed_projects WHERE id = ?1)",
                )?
                .query_row([id], |r| r.get(0))?;
            if known || crate::project_links::comes_with_a_join(tx, view, now)? {
                return Ok(false);
            }
            insert_seen(tx, view, in_use)?;
            Ok(true)
        })
    }

    /// Makes a project of this machine with no repository yet, such as one a person names in
    /// `rondun files project <name>`. The same id again: the same project.
    pub fn create_project(&mut self, id: &str, name: &str, folder: &str) -> Result<ProjectRow> {
        rules::project::check_name(name)?;
        self.write(Millis::ZERO, |tx| {
            if let Some(p) = find(tx, id)? {
                return if p.name == name {
                    Ok(p)
                } else {
                    Err(Refusal::new(Code::IdReused).into())
                };
            }
            tx.execute(
                "INSERT INTO projects (id, name, folder) VALUES (?1, ?2, ?3)",
                params![id, name, folder],
            )?;
            get(tx, id)
        })
    }

    /// The server's answer to `repository_project_set` for a project still `joining`: it is now
    /// the team's (`joining → team`). If the server answered with another project (a teammate
    /// made it first), this machine's files move to that id in the same transaction
    /// ([`Store::adopt_project`]). The shortcuts in the answer are kept as the server's copy.
    pub fn project_joined(
        &mut self,
        proposed: &str,
        answer: &api::project::RepositoryProject,
    ) -> Result<ProjectRow> {
        let id = answer.project.id.as_str();
        let team = answer.project.team.as_str();
        self.write(Millis::ZERO, |tx| {
            let p = match find(tx, proposed)? {
                Some(p) => p,
                // Already adopted by an earlier answer.
                None => get(tx, id)?,
            };
            if p.id == id && p.home == Home::Team {
                return Ok(p);
            }
            if p.home != Home::Joining {
                return Err(Refusal::new(Code::WrongState).into());
            }
            tx.execute(
                "UPDATE projects SET home = ?2, team_id = ?3, name = ?4
                 WHERE id = ?1 AND home = 'joining'",
                params![
                    p.id,
                    project_home_step(Home::Joining, ProjectHomeMove::Joined)?.as_str(),
                    team,
                    answer.project.name
                ],
            )?;
            let by_itself = crate::sending::stored(tx, &p.id)? == Sending::ByItself;
            // Before its files and those of the one that joins are together.
            if p.id != id && find(tx, id)?.is_some() {
                kept_is_the_teams(tx, id, team)?;
            }
            adopt(tx, &p.id, id)?;
            crate::sending::settle(tx, id)?;
            // The one kept here from before may ask first, and nobody asked for the one that joins:
            // that was shared. What waited in the other waits on.
            if by_itself && crate::sending::asks_first(&get(tx, id)?) {
                crate::sending::shared(tx, id)?;
            }
            let repositories: Vec<String> = {
                let mut stmt = tx.prepare_cached(
                    "SELECT repository_id FROM project_repositories WHERE project_id = ?1",
                )?;
                stmt.query_map([id], |r| r.get(0))?
                    .collect::<rusqlite::Result<_>>()?
            };
            for repository in repositories {
                save_shortcuts(tx, &repository, &answer.shortcuts)?;
            }
            get(tx, id)
        })
    }

    /// The team's list has `view`, and this machine keeps that project as its own: an older program
    /// left it, or this machine left the team and is in it again. It is the team's from now on, in
    /// the folder it has, and followed. The caller has just looked at that folder: what this
    /// machine knows of it waits for a person's yes ([`Store::share_waiting`]). Returns whether it
    /// moved.
    pub fn back_in_team(&mut self, view: &api::project::ProjectView) -> Result<bool> {
        rules::project::check_name(&view.name)?;
        let id = view.id.as_str();
        self.write(Millis::ZERO, |tx| {
            if find(tx, id)?.is_none_or(|p| p.home != Home::Machine) {
                return Ok(false);
            }
            back_in_team(tx, id, view.team.as_str())?;
            tx.execute(
                "UPDATE projects SET name = ?2 WHERE id = ?1",
                params![id, view.name],
            )?;
            Ok(true)
        })
    }

    /// One move of a project's home (plan 07, 3.2): `share` (with `team`), `join_refused`,
    /// `leave`, `left_cleared`. `left_cleared` is refused while a clean copy of a team file is
    /// still on disk; it then deletes the rows of team files that are gone from disk, and makes
    /// every other file a file of this machine again.
    pub fn project_home(
        &mut self,
        id: &str,
        mv: ProjectHomeMove,
        team: Option<&str>,
    ) -> Result<ProjectRow> {
        self.write(Millis::ZERO, |tx| home_move(tx, id, mv, team))
    }

    /// The team refused the share of a project that is joining it: `joining → machine`
    /// (`JoinRefused`, `WHERE home = 'joining'`) and the refusal kept, in one write, so the
    /// place that offered the share can say why. Repeating it changes nothing.
    pub fn project_share_refused(&mut self, id: &str, refusal: &Refusal) -> Result<ProjectRow> {
        let kept = serde_json::json!({
            "code": refusal.code.as_str(),
            "message": refusal.message,
        });
        self.write(Millis::ZERO, |tx| {
            let p = get(tx, id)?;
            if p.home != Home::Joining {
                return Ok(p);
            }
            home_move(tx, id, ProjectHomeMove::JoinRefused, None)?;
            tx.execute(
                "UPDATE projects SET share_refused = ?2 WHERE id = ?1 AND home = 'machine'",
                params![id, kept.to_string()],
            )?;
            get(tx, id)
        })
    }

    /// Keeps why the share of a project of this machine was refused before it started (the
    /// core said no at once): the same place as the team's refusal.
    pub fn keep_share_refusal(&mut self, id: &str, refusal: &Refusal) -> Result<()> {
        let kept = serde_json::json!({
            "code": refusal.code.as_str(),
            "message": refusal.message,
        });
        self.write(Millis::ZERO, |tx| {
            tx.execute(
                "UPDATE projects SET share_refused = ?2 WHERE id = ?1 AND home = 'machine'",
                params![id, kept.to_string()],
            )?;
            Ok(())
        })
    }

    /// Moves the files of project `from` into `to`, keeping their history, and deletes `from`.
    /// When this machine doesn't keep `to` yet, `from` simply takes its id.
    pub fn adopt_project(&mut self, from: &str, to: &str) -> Result<()> {
        self.write(Millis::ZERO, |tx| adopt(tx, from, to))
    }

    /// A local repository's project (plan 07, 3.3): attached when it has none, the same when it
    /// has one and `seen` is `None`, moved when `seen` is the project it is in, else `stale`. The
    /// project `to` must exist. The server's word, for a repository in a project of its team; a
    /// person's is [`Store::repository_into`].
    pub fn set_repository_project(
        &mut self,
        repository: &str,
        to: &str,
        seen: Option<&str>,
    ) -> Result<ProjectRow> {
        self.write(Millis::ZERO, |tx| {
            attach(tx, repository, to, seen, PlacedBy::Rondun)
        })
    }

    /// [`Store::set_repository_project`], decided by a person on this machine (callers check that
    /// no agent asks), for a project that may be new: it is made with `name` in the same write, so
    /// a repository that can't move leaves no empty project behind. The same id again: the
    /// project as it is.
    pub fn repository_into(
        &mut self,
        repository: &str,
        to: &str,
        name: Option<&str>,
        in_use: InUse<'_>,
        seen: Option<&str>,
    ) -> Result<ProjectRow> {
        self.write(Millis::ZERO, |tx| {
            if find(tx, to)?.is_none() {
                let name = name.ok_or_else(|| {
                    Refusal::with_message(
                        Code::NotFound,
                        "No such project. Give a name to make it.",
                    )
                })?;
                rules::project::check_name(name)?;
                let folder = free_folder(tx, &name_from(name), in_use)?;
                tx.execute(
                    "INSERT INTO projects (id, name, folder) VALUES (?1, ?2, ?3)",
                    params![to, name, folder],
                )?;
            }
            attach(tx, repository, to, seen, PlacedBy::Person)
        })
    }

    /// Unlinks a local repository from its project on this machine without deleting any files.
    /// Team-synced repositories must either move to another project or leave the team first.
    pub fn detach_repository_project(&mut self, repository: &str) -> Result<ProjectRow> {
        self.write(Millis::ZERO, |tx| {
            let Some(current) = of_repository(tx, repository)? else {
                return Err(Refusal::new(Code::NotFound).into());
            };
            if current.home == Home::Team {
                return Err(Refusal::with_message(
                    Code::NotAllowed,
                    "Move this repository to another project, or leave the team first.",
                )
                .into());
            }
            let changed = tx.execute(
                "DELETE FROM project_repositories WHERE repository_id = ?1 AND project_id = ?2",
                params![repository, current.id],
            )?;
            if changed == 0 {
                return Err(Refusal::new(Code::Stale).into());
            }
            // A person took it out: the project they had it in isn't one that was left behind.
            tx.execute(
                "DELETE FROM left_projects WHERE repository_id = ?1 AND project_id = ?2",
                params![repository, current.id],
            )?;
            get(tx, &current.id)
        })
    }

    /// Removes a project from this computer, unlinking any repositories attached to it without
    /// deleting those repositories or their sessions.
    pub fn delete_project(&mut self, id: &str) -> Result<ProjectRow> {
        self.write(Millis::ZERO, |tx| {
            let current = get(tx, id)?;
            if current.team_id.is_some() {
                tx.execute(
                    "INSERT OR IGNORE INTO removed_projects (id) VALUES (?1)",
                    [id],
                )?;
            }
            tx.execute(
                "DELETE FROM project_shortcuts WHERE source_project_id = ?1",
                [id],
            )?;
            crate::project_links::remove(tx, id, false)?;
            Ok(current)
        })
    }

    /// Turns following a project on or off (plan 07, 3.9), as `actor` asks: `follow_step`
    /// decides, with the home and the state read in this write, and the UPDATE checks both.
    pub fn set_follow(&mut self, id: &str, to: Follow, actor: &Actor) -> Result<ProjectRow> {
        self.write(Millis::ZERO, |tx| {
            let p = get(tx, id)?;
            let to = follow_step(p.follow, to, p.home, actor)?;
            let changed = tx.execute(
                "UPDATE projects SET follow = ?3 WHERE id = ?1 AND follow = ?2 AND home = ?4",
                params![id, p.follow.as_str(), to.as_str(), p.home.as_str()],
            )?;
            if changed == 0 {
                return Err(Refusal::new(Code::Stale).into());
            }
            get(tx, id)
        })
    }

    /// Moves the folder's state (plan 07, 3.8). `seen`: the state the scan or the person saw;
    /// another state now is `stale`.
    pub fn folder_move(
        &mut self,
        id: &str,
        mv: FolderMove,
        seen: FolderState,
    ) -> Result<ProjectRow> {
        self.write(Millis::ZERO, |tx| {
            let to = folder_step(seen, mv)?;
            let changed = tx.execute(
                "UPDATE projects SET folder_state = ?3 WHERE id = ?1 AND folder_state = ?2",
                params![id, seen.as_str(), to.as_str()],
            )?;
            if changed == 0 {
                get(tx, id)?;
                return Err(Refusal::new(Code::Stale).into());
            }
            get(tx, id)
        })
    }

    /// Moves the cursor forward to `cursor`; an older one changes nothing.
    pub fn set_cursor(&mut self, id: &str, cursor: i64) -> Result<()> {
        self.write(Millis::ZERO, |tx| {
            get(tx, id)?;
            tx.execute(
                "UPDATE projects SET cursor = ?2 WHERE id = ?1 AND cursor < ?2",
                params![id, cursor],
            )?;
            Ok(())
        })
    }

    /// Back to the start: the server said the cursor was beyond its newest change (`reset`).
    pub fn reset_cursor(&mut self, id: &str) -> Result<()> {
        self.write(Millis::ZERO, |tx| {
            get(tx, id)?;
            tx.execute("UPDATE projects SET cursor = 0 WHERE id = ?1", [id])?;
            Ok(())
        })
    }

    /// When a scan or a pass with the team last ended. Of a project's passes, one every few seconds,
    /// it writes the time of one a minute ([`TIMES_EVERY`]).
    pub fn set_project_times(
        &mut self,
        id: &str,
        scan: Option<Millis>,
        sync: Option<Millis>,
    ) -> Result<()> {
        // Never written, old enough, or ahead of the new one: the clock was set back.
        let due = |new: &str, old: &str| {
            let every = TIMES_EVERY.0;
            format!("coalesce({new} < {old} OR {new} >= {old} + {every}, {new} IS NOT NULL)")
        };
        let due = format!(
            "({} OR {})",
            due("?2", "last_scan_at"),
            due("?3", "last_sync_at")
        );
        let (scan, sync) = (scan.map(|m| m.0), sync.map(|m| m.0));
        // Asked in a read first: a write takes the store's lock, also one that changes nothing.
        let is_due: Option<bool> = self.read(Millis::ZERO, |tx| {
            Ok(tx
                .prepare_cached(&format!("SELECT {due} FROM projects WHERE id = ?1"))?
                .query_row(params![id, scan, sync], |r| r.get(0))
                .optional()?)
        })?;
        if !is_due.ok_or_else(|| Refusal::new(Code::NotFound))? {
            return Ok(());
        }
        self.write(Millis::ZERO, |tx| {
            tx.prepare_cached(&format!(
                "UPDATE projects SET last_scan_at = coalesce(?2, last_scan_at),
                   last_sync_at = coalesce(?3, last_sync_at) WHERE id = ?1 AND {due}"
            ))?
            .execute(params![id, scan, sync])?;
            Ok(())
        })
    }

    /// Why sending stopped for the whole project, or `None` when it runs again.
    pub fn set_stopped(&mut self, id: &str, why: Option<&Refusal>) -> Result<()> {
        let json = why.map(|r| {
            serde_json::json!({"code": r.code.as_str(), "message": r.message}).to_string()
        });
        self.write(Millis::ZERO, |tx| {
            get(tx, id)?;
            tx.execute(
                "UPDATE projects SET stopped = ?2 WHERE id = ?1",
                params![id, json],
            )?;
            Ok(())
        })
    }

    /// Keeps the server's list of a team repository's shortcuts: each one's state and what its
    /// status says now. Shortcuts the list doesn't have are deleted here.
    pub fn save_shortcuts(
        &mut self,
        repository: &str,
        all: &[api::project::ShortcutView],
    ) -> Result<()> {
        self.write(Millis::ZERO, |tx| save_shortcuts(tx, repository, all))
    }

    /// A shortcut of a repository of this machine, decided here (plan 07, 3.4). The same id with
    /// the same content again: the same shortcut; with other content: `id_reused`.
    pub fn put_shortcut(
        &mut self,
        id: &str,
        repository: &str,
        source: &str,
        prefix: &str,
    ) -> Result<ShortcutRow> {
        check_prefix(prefix)?;
        self.write(Millis::ZERO, |tx| {
            let existing = shortcut(tx, id)?;
            if let Some(s) = &existing
                && (s.repository_id != repository
                    || s.source_project_id != source
                    || s.prefix != prefix)
            {
                return Err(Refusal::new(Code::IdReused).into());
            }
            let state = shortcut_step(
                existing.as_ref().map(|s| s.state),
                ShortcutMove::Create,
                &person(),
                true,
            )?;
            if let Some(s) = existing {
                return Ok(s);
            }
            crate::repositories::get(tx, repository)?;
            let src = get(tx, source)?;
            if of_repository(tx, repository)?.is_some_and(|p| p.id == source) {
                return Err(Refusal::with_message(
                    Code::BadInput,
                    "A shortcut shows another project, not the repository's own.",
                )
                .into());
            }
            let taken: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM project_shortcuts WHERE repository_id = ?1
                   AND source_project_id = ?2 AND prefix = ?3 AND state = 'active')",
                params![repository, source, prefix],
                |r| r.get(0),
            )?;
            if taken {
                return Err(Refusal::with_message(
                    Code::WrongState,
                    "This repository already has that shortcut.",
                )
                .into());
            }
            tx.execute(
                "INSERT INTO project_shortcuts (id, repository_id, source_project_id, source_name,
                   prefix, state) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![id, repository, source, src.name, prefix, state.as_str()],
            )?;
            shortcut(tx, id)?.ok_or_else(|| Refusal::new(Code::NotFound).into())
        })
    }

    /// Removes a shortcut of a repository of this machine. Again: the same answer.
    pub fn remove_shortcut(&mut self, id: &str) -> Result<ShortcutRow> {
        self.write(Millis::ZERO, |tx| {
            let s = shortcut(tx, id)?;
            let to = shortcut_step(
                s.as_ref().map(|s| s.state),
                ShortcutMove::Remove,
                &person(),
                true,
            )?;
            tx.execute(
                "UPDATE project_shortcuts SET state = ?2 WHERE id = ?1 AND state = 'active'",
                params![id, to.as_str()],
            )?;
            shortcut(tx, id)?.ok_or_else(|| Refusal::new(Code::NotFound).into())
        })
    }

    /// The shortcuts of a repository, with their status now.
    pub fn shortcuts(&mut self, repository: &str) -> Result<Vec<ShortcutRow>> {
        self.read(Millis::ZERO, |tx| {
            let mut stmt = tx.prepare_cached(&format!(
                "SELECT {SHORTCUT_COLUMNS} FROM project_shortcuts WHERE repository_id = ?1
                 ORDER BY source_name, prefix, id"
            ))?;
            let mut rows = stmt.query([repository])?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                out.push(shortcut_from_row(r)?);
            }
            Ok(out)
        })
    }

    /// What an agent of this repository reaches (`rules::project::agent_reach`'s scope): its
    /// project, and each shortcut whose status is `active`.
    pub fn scope_of(&mut self, repository: &str) -> Result<Scope> {
        let own = self.project_of(repository)?.map(|p| p.id);
        let shortcuts = self
            .shortcuts(repository)?
            .into_iter()
            .filter(|s| s.status == ShortcutStatus::Active)
            .map(|s| (s.source_project_id, s.prefix))
            .collect();
        Ok(Scope { own, shortcuts })
    }
}

pub(crate) fn save_shortcuts(
    tx: &Transaction<'_>,
    repository: &str,
    all: &[api::project::ShortcutView],
) -> Result<()> {
    let mut listed = Vec::new();
    for s in all {
        let status = s.status.known().ok_or_else(|| {
            StoreError::Refused(Refusal::with_message(
                Code::BadInput,
                format!(
                    "A shortcut status this version doesn't know: {}",
                    s.status.as_str()
                ),
            ))
        })?;
        listed.push((s, status));
    }
    // What the list no longer has goes first, then the removed ones, then the rest: a shortcut
    // made again has a new id and the same repository, project and folder as the one it
    // replaces, and only one of them may be active at a time.
    // A removed one stays, so a later stale answer that still lists it can't make it again.
    let ids: Vec<String> = {
        let mut stmt = tx.prepare_cached(
            "SELECT id FROM project_shortcuts WHERE repository_id = ?1 AND state <> ?2",
        )?;
        stmt.query_map(params![repository, ShortcutState::Removed.as_str()], |r| {
            r.get(0)
        })?
        .collect::<rusqlite::Result<_>>()?
    };
    for id in ids
        .iter()
        .filter(|id| !listed.iter().any(|(s, _)| s.id.as_str() == id.as_str()))
    {
        tx.execute("DELETE FROM project_shortcuts WHERE id = ?1", [id])?;
    }
    listed.sort_by_key(|(_, status)| *status != ShortcutStatus::Removed);
    for (s, status) in listed {
        let state = if status == ShortcutStatus::Removed {
            ShortcutState::Removed
        } else {
            ShortcutState::Active
        };
        tx.execute(
            "INSERT INTO project_shortcuts (id, repository_id, source_project_id, source_name,
               prefix, state, maker_is_member, source_live)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT (id) DO UPDATE SET source_name = excluded.source_name,
               state = CASE WHEN project_shortcuts.state = ?9 THEN project_shortcuts.state
                            ELSE excluded.state END,
               maker_is_member = excluded.maker_is_member,
               source_live = excluded.source_live",
            params![
                s.id.as_str(),
                repository,
                s.source.id.as_str(),
                s.source.name,
                s.prefix,
                state.as_str(),
                i64::from(status != ShortcutStatus::Lapsed),
                i64::from(status != ShortcutStatus::SourceGone),
                // Nothing moves a shortcut out of `removed` (`shortcut_step`): an answer read
                // before the removal never brings it back.
                ShortcutState::Removed.as_str(),
            ],
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::test_support::{T0, repo, store};
    use rules::Millis;
    use rules::project::Follow;
    use rules::repository::Home;

    fn free(_: &str) -> bool {
        false
    }

    fn view(id: &str, name: &str) -> api::project::ProjectView {
        let json = api::examples::all()
            .into_iter()
            .find(|e| e.name == "project.active")
            .expect("an example project")
            .json;
        let inner = json
            .as_object()
            .and_then(|o| o.values().find(|v| v.get("seq").is_some()))
            .cloned()
            .unwrap_or(json);
        let mut v: api::project::ProjectView = serde_json::from_value(inner).unwrap();
        v.id = api::common::ProjectId::new(id);
        v.name = name.into();
        v
    }

    /// A pass ends every few seconds for each project. Most of them write no time, and take no lock
    /// for it: here another program holds it.
    #[test]
    fn the_times_of_a_project_are_written_once_a_minute() {
        let dir = std::env::temp_dir().join(format!("as-times-{}", crate::new_id()));
        let open = || crate::Store::open(&dir.join(crate::FILE_NAME)).unwrap();
        let (mut s, mut other) = (open(), open());
        s.create_project("p", "notes", "notes").unwrap();
        let times = |s: &mut crate::Store| {
            let p = s.project("p").unwrap();
            (p.last_scan_at, p.last_sync_at)
        };
        s.set_project_times("p", Some(T0), None).unwrap();
        assert_eq!(times(&mut s), (Some(T0), None));
        // The other time was never written: it is due.
        s.set_project_times("p", None, Some(T0)).unwrap();
        assert_eq!(times(&mut s), (Some(T0), Some(T0)));

        let soon = T0 + Millis::MINUTE - Millis(1);
        other
            .write(soon, |_| {
                s.set_project_times("p", Some(soon), None)?;
                s.set_project_times("p", None, Some(soon))
            })
            .unwrap();
        assert_eq!(times(&mut s), (Some(T0), Some(T0)));

        let due = T0 + Millis::MINUTE;
        s.set_project_times("p", Some(due), Some(due)).unwrap();
        assert_eq!(times(&mut s), (Some(due), Some(due)));
        // The clock was set back: a time that lies ahead doesn't stay until the clock is there.
        s.set_project_times("p", None, Some(T0)).unwrap();
        assert_eq!(times(&mut s), (Some(due), Some(T0)));
        assert!(s.set_project_times("gone", Some(due), None).is_err());
        drop((s, other));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_project_the_team_has_is_kept_once_in_a_free_folder() {
        let mut s = store();
        let r = repo(&mut s);
        // This machine's own project already has the folder "app".
        s.ensure_project(&r.id, &free, "p-mine", T0).unwrap();
        let first = s.seen_project(&view("p-team", "App"), &free).unwrap();
        assert_eq!(first.name, "App");
        assert_eq!(first.home, Home::Team);
        assert_eq!(first.follow, Follow::On);
        assert_eq!(first.folder, "app-2");
        assert!(first.team_id.is_some());
        let again = s.seen_project(&view("p-team", "renamed"), &free).unwrap();
        assert_eq!(again, first);
        assert_eq!(
            s.project_repositories("p-team").unwrap(),
            Vec::<String>::new()
        );
        assert_eq!(s.project_repositories("p-mine").unwrap(), vec![r.id]);
    }

    #[test]
    fn discovery_respects_projects_that_stopped_syncing_or_were_removed() {
        let mut s = store();
        let project = view("p-team", "app");
        assert!(s.discover_project(&project, &free, T0).unwrap());
        s.set_follow("p-team", Follow::Off, &super::person())
            .unwrap();
        assert!(!s.discover_project(&project, &free, T0).unwrap());
        assert_eq!(s.project("p-team").unwrap().follow, Follow::Off);
        s.delete_project("p-team").unwrap();
        assert!(!s.discover_project(&project, &free, T0).unwrap());
        assert!(
            s.discover_project(&view("p-new", "app"), &free, T0)
                .unwrap()
        );
    }

    /// A folder that still holds files of a project that has moved out goes to nobody.
    #[test]
    fn a_folder_in_use_on_disk_is_passed_over() {
        let mut s = store();
        let r = repo(&mut s);
        let left = |name: &str| name == "app" || name == "app-2";
        let own = s.ensure_project(&r.id, &left, "p-own", T0).unwrap();
        assert_eq!(own.folder, "app-3");
        let seen = s.seen_project(&view("p-seen", "app"), &left).unwrap();
        assert_eq!(seen.folder, "app-4");
        assert!(
            s.discover_project(&view("p-found", "app"), &left, T0)
                .unwrap()
        );
        assert_eq!(s.project("p-found").unwrap().folder, "app-5");
        let web = other_repo(&mut s, "web");
        let made = s.repository_into(&web.id, "p-made", Some("app"), &left, None);
        assert_eq!(made.unwrap().folder, "app-6");
    }

    /// A project a person makes for a repository: asked again with its id it is the same one, and
    /// a move that is refused leaves none behind.
    #[test]
    fn a_new_project_and_its_repository_are_one_write() {
        let mut s = store();
        let r = repo(&mut s);
        let old = s.ensure_project(&r.id, &free, "p-old", T0).unwrap();
        let made = |s: &mut crate::Store, seen: &str| {
            s.repository_into(&r.id, "p-new", Some("Shop"), &free, Some(seen))
        };
        assert!(made(&mut s, "p-another").is_err(), "the repository moved");
        assert!(s.project("p-new").is_err());
        let first = made(&mut s, &old.id).unwrap();
        assert_eq!(
            (first.name.as_str(), first.folder.as_str()),
            ("Shop", "shop")
        );
        // The app didn't hear the answer: it still thinks the repository is in the old one.
        assert_eq!(made(&mut s, &old.id).unwrap(), first);
        assert_eq!(made(&mut s, "p-new").unwrap(), first);
        assert_eq!(s.projects().unwrap().len(), 2);
        assert_eq!(s.project_of(&r.id).unwrap().unwrap().id, "p-new");
    }

    /// The server names, for a project that joins, one that this machine keeps: not followed, or
    /// its own again after it left the team. From then on it is the team's and followed.
    #[test]
    fn a_kept_project_another_joins_is_the_teams_and_followed() {
        use rules::project::ProjectHomeMove;
        let answer = api::project::RepositoryProject {
            project: view("p-team", "app"),
            shortcuts: Vec::new(),
            attached_now: false,
        };
        let team = answer.project.team.as_str();
        for left in [false, true] {
            let mut s = store();
            s.seen_project(&answer.project, &free).unwrap();
            s.set_follow("p-team", Follow::Off, &super::person())
                .unwrap();
            if left {
                s.project_home("p-team", ProjectHomeMove::Leave, None)
                    .unwrap();
            }
            let r = repo(&mut s);
            s.ensure_project(&r.id, &free, "p-own", T0).unwrap();
            s.project_home("p-own", ProjectHomeMove::Share, Some(team))
                .unwrap();
            if left {
                // Half way out, its files are being taken away: the join waits.
                assert!(s.project_joined("p-own", &answer).is_err());
                assert_eq!(s.project("p-own").unwrap().home, Home::Joining);
                s.project_home("p-team", ProjectHomeMove::LeftCleared, None)
                    .unwrap();
                assert_eq!(s.project("p-team").unwrap().home, Home::Machine);
            }
            let p = s.project_joined("p-own", &answer).unwrap();
            assert_eq!((p.id.as_str(), p.home), ("p-team", Home::Team), "{left}");
            assert_eq!(p.team_id.as_deref(), Some(team), "{left}");
            assert_eq!(p.follow, Follow::On, "{left}");
            assert_eq!(s.project_of(&r.id).unwrap().unwrap().id, "p-team");
        }
    }

    /// Saves `path` in `project` with this content, by its hash, over what was there.
    fn save(s: &mut crate::Store, project: &str, path: &str, sha: &str) -> crate::FileRow {
        let was = s.file_at(project, path).unwrap();
        let was = was.filter(|f| f.path == path);
        let change = crate::DiskChange {
            project: project.into(),
            path: path.into(),
            new_id: format!("{project}:{path}"),
            content: Some(crate::DiskStat {
                sha256: Some(sha.into()),
                size: 3,
                mtime_ns: 1,
                executable: false,
            }),
            seen: was.and_then(|f| f.disk_sha256),
            made_by: rules::project_file::VersionSource::Folder,
            session: None,
        };
        s.record_change(&change, T0).unwrap()
    }

    /// `path` is gone from the folder.
    fn gone(s: &mut crate::Store, project: &str, path: &str) {
        let was = s.file_at(project, path).unwrap().unwrap();
        let change = crate::DiskChange {
            project: project.into(),
            path: path.into(),
            new_id: "unused".into(),
            content: None,
            seen: was.disk_sha256,
            made_by: rules::project_file::VersionSource::Folder,
            session: None,
        };
        s.record_change(&change, T0).unwrap();
    }

    /// Each file of `project` as `path sync held`.
    fn files(s: &mut crate::Store, project: &str) -> Vec<String> {
        let rows = s.files(project).unwrap();
        rows.iter()
            .map(|f| {
                let held = f.held.map(|h| format!(" {h}")).unwrap_or_default();
                format!("{} {}{held}", f.path, f.sync)
            })
            .collect()
    }

    /// A project of this machine that the team has: it is the team's again. What is in it waits for
    /// a person's yes, whatever happens to it meanwhile. What is saved from then on doesn't.
    #[test]
    fn a_project_the_team_has_is_its_again_and_what_was_saved_waits() {
        use rules::project::ProjectHomeMove;
        use rules::project_file::HeldBack;
        let mut s = store();
        let v = view("p-team", "app");
        s.create_project("p-team", "old", "shop").unwrap();
        for path in ["changed.md", "gone.md", "secret.md", "twin.md", "TWIN.md"] {
            save(&mut s, "p-team", path, "aa");
        }
        s.hold("p-team:secret.md", HeldBack::Secret).unwrap();
        let mut big = crate::DiskChange {
            project: "p-team".into(),
            path: "video.mov".into(),
            new_id: "p-team:video.mov".into(),
            content: Some(crate::DiskStat {
                sha256: None,
                size: 9_000_000,
                mtime_ns: 1,
                executable: false,
            }),
            seen: None,
            made_by: rules::project_file::VersionSource::Folder,
            session: None,
        };
        s.record_change(&big, T0).unwrap();

        assert!(s.back_in_team(&v).unwrap());
        assert!(!s.back_in_team(&v).unwrap(), "once");
        let p = s.project("p-team").unwrap();
        assert_eq!((p.home, p.follow), (Home::Team, Follow::On));
        assert_eq!((p.name.as_str(), p.folder.as_str()), ("app", "shop"));
        assert_eq!(p.team_id.as_deref(), Some(v.team.as_str()));
        let waits = |path: &str| format!("{path} held_back not_shared");
        let mut all = vec![
            "TWIN.md held_back bad_name".to_owned(),
            waits("changed.md"),
            waits("gone.md"),
            waits("secret.md"),
            waits("twin.md"),
            waits("video.mov"),
        ];
        assert_eq!(files(&mut s, "p-team"), all);

        save(&mut s, "p-team", "changed.md", "bb");
        if let Some(content) = &mut big.content {
            content.size += 1;
        }
        s.record_change(&big, T0).unwrap();
        assert_eq!(files(&mut s, "p-team"), all, "changed again, they wait");
        save(&mut s, "p-team", "new.md", "cc");
        all.insert(3, "new.md pending".into());
        // Gone before anybody said yes: nothing is left to say it for.
        gone(&mut s, "p-team", "gone.md");
        assert!(s.claim_write("p-team:gone.md", "w-1").unwrap().is_none());
        all[2] = "gone.md synced".into();
        assert_eq!(files(&mut s, "p-team"), all);
        for id in ["p-team:changed.md", "p-team:secret.md", "p-team:video.mov"] {
            assert!(s.claim_write(id, "w-2").unwrap().is_none(), "{id}");
        }

        assert_eq!(s.share_waiting("p-team").unwrap(), 4);
        assert_eq!(s.share_waiting("p-team").unwrap(), 0);
        let sent = [
            "TWIN.md held_back bad_name",
            "changed.md pending",
            "gone.md synced",
            "new.md pending",
            "secret.md pending",
            "twin.md pending",
            "video.mov held_back too_large",
        ];
        assert_eq!(files(&mut s, "p-team"), sent);

        // It leaves the team again before the yes: then it is only here, and nothing waits.
        let mut s = store();
        s.create_project("p-team", "app", "app").unwrap();
        save(&mut s, "p-team", "a.md", "aa");
        s.back_in_team(&v).unwrap();
        for mv in [ProjectHomeMove::Leave, ProjectHomeMove::LeftCleared] {
            assert!(!s.back_in_team(&v).unwrap());
            s.project_home("p-team", mv, None).unwrap();
        }
        assert_eq!(files(&mut s, "p-team"), ["a.md pending"]);
        assert!(s.back_in_team(&v).unwrap());
        assert_eq!(files(&mut s, "p-team"), [waits("a.md")]);
    }

    /// What waits for a person's yes is what was saved, not its name: renamed, copied or put back,
    /// it waits as before. What is new doesn't, and after the yes nothing does.
    #[test]
    fn what_waits_for_a_yes_waits_under_every_name() {
        let mut s = store();
        s.create_project("p-team", "app", "app").unwrap();
        let saved = [
            ("a.md", "a1"),
            ("b.md", "b1"),
            ("away.md", "c1"),
            ("twin.md", "d1"),
            ("TWIN.md", "e1"),
        ];
        for (path, sha) in saved {
            save(&mut s, "p-team", path, sha);
        }
        gone(&mut s, "p-team", "away.md");
        assert!(s.back_in_team(&view("p-team", "app")).unwrap());
        let now = |s: &mut crate::Store, path: &str| {
            let f = s.file_at("p-team", path).unwrap().unwrap();
            assert_eq!(f.path, path);
            let held = f.held.map(|h| format!(" {h}")).unwrap_or_default();
            let claimed = s.claim_write(&f.id, &format!("w-{path}")).unwrap();
            assert_eq!(
                claimed.is_some(),
                f.sync == rules::project_file::FileSync::Pending
            );
            format!("{}{held}", f.sync)
        };
        let waits = "held_back not_shared";
        // A scan records what is gone before what is new.
        let renamed = |s: &mut crate::Store, from: &str, to: &str, sha: &str| {
            gone(s, "p-team", from);
            save(s, "p-team", to, sha);
            assert_eq!(now(s, to), waits, "{from} is {to} now");
        };
        renamed(&mut s, "a.md", "renamed.md", "a1");
        renamed(&mut s, "renamed.md", "notes/again.md", "a1");
        save(&mut s, "p-team", "notes/again.md", "a2");
        renamed(&mut s, "notes/again.md", "changed.md", "a2");
        renamed(&mut s, "changed.md", "as-it-was.md", "a1");
        save(&mut s, "p-team", "copy.md", "b1");
        for path in ["b.md", "copy.md"] {
            gone(&mut s, "p-team", path);
        }
        save(&mut s, "p-team", "of-the-copy.md", "b1");
        assert_eq!(now(&mut s, "of-the-copy.md"), waits);
        // Not in the folder when the team had the project again, but saved before.
        save(&mut s, "p-team", "away.md", "c1");
        assert_eq!(now(&mut s, "away.md"), waits);
        // Held back for its name, which says nothing of what is in it.
        save(&mut s, "p-team", "TWIN.md", "e2");
        renamed(&mut s, "TWIN.md", "free.md", "e2");

        save(&mut s, "p-team", "new.md", "f1");
        gone(&mut s, "p-team", "free.md");
        save(&mut s, "p-team", "new-too.md", "e3");
        for path in ["new.md", "new-too.md"] {
            assert_eq!(now(&mut s, path), "pending", "{path}");
        }

        assert_eq!(s.share_waiting("p-team").unwrap(), 4);
        save(&mut s, "p-team", "late.md", "b1");
        let all = [
            "as-it-was.md",
            "away.md",
            "late.md",
            "of-the-copy.md",
            "twin.md",
        ];
        for path in all {
            let f = s.file_at("p-team", path).unwrap().unwrap();
            assert!(
                s.claim_write(&f.id, &format!("y-{path}"))
                    .unwrap()
                    .is_some()
            );
        }
    }

    /// A big file is known by its size until it is read.
    #[test]
    fn a_big_file_that_waits_unread_waits_under_every_name() {
        let mut s = store();
        s.create_project("p-team", "app", "app").unwrap();
        let film = |s: &mut crate::Store, path: &str, sha: Option<&str>, size: i64| {
            let was = s.file_at("p-team", path).unwrap();
            let change = crate::DiskChange {
                project: "p-team".into(),
                path: path.into(),
                new_id: format!("p-team:{path}"),
                content: Some(crate::DiskStat {
                    sha256: sha.map(str::to_owned),
                    size,
                    mtime_ns: 1,
                    executable: false,
                }),
                seen: was.and_then(|f| f.disk_sha256),
                made_by: rules::project_file::VersionSource::Folder,
                session: None,
            };
            let f = s.record_change(&change, T0).unwrap();
            let held = f.held.map(|h| format!(" {h}")).unwrap_or_default();
            format!("{}{held}", f.sync)
        };
        film(&mut s, "film.mov", None, 9_000_000);
        assert!(s.back_in_team(&view("p-team", "app")).unwrap());
        s.conn()
            .execute("UPDATE projects SET bucket = 1", [])
            .unwrap();
        gone(&mut s, "p-team", "film.mov");
        let waits = "held_back not_shared";
        assert_eq!(film(&mut s, "cut.mov", Some("a1"), 9_000_000), waits);
        assert_eq!(film(&mut s, "cut.mov", Some("a2"), 9_000_001), waits);
        gone(&mut s, "p-team", "cut.mov");
        assert_eq!(film(&mut s, "last.mov", Some("a2"), 9_000_001), waits);
        assert_eq!(film(&mut s, "other.mov", Some("b1"), 8_000_000), "pending");
    }

    /// A project that a person shares joins one that is only this machine's here, and the team
    /// has. The yes was for the files of the first: those of the other wait for their own, but for
    /// one that both have.
    #[test]
    fn a_yes_for_one_project_is_none_for_the_one_it_joins() {
        use rules::project::ProjectHomeMove;
        let mut s = store();
        let answer = api::project::RepositoryProject {
            project: view("p-team", "app"),
            shortcuts: Vec::new(),
            attached_now: false,
        };
        s.create_project("p-team", "app", "app").unwrap();
        save(&mut s, "p-team", "both.md", "aa");
        save(&mut s, "p-team", "kept.md", "cc");
        save(&mut s, "p-team", "kept.md", "aa");
        let r = repo(&mut s);
        s.ensure_project(&r.id, &free, "p-own", T0).unwrap();
        save(&mut s, "p-own", "both.md", "aa");
        save(&mut s, "p-own", "shared.md", "aa");
        let team = answer.project.team.as_str();
        s.project_home("p-own", ProjectHomeMove::Share, Some(team))
            .unwrap();
        s.project_joined("p-own", &answer).unwrap();
        let rows = files(&mut s, "p-team");
        let there: Vec<&str> = rows
            .iter()
            .map(String::as_str)
            .filter(|f| !f.ends_with("synced"))
            .collect();
        let want = [
            "both.md pending",
            "kept.md held_back not_shared",
            "shared.md pending",
        ];
        assert_eq!(there, want);
        // What the person shared is sent, though a file that waits holds the same.
        for path in ["both.md", "shared.md"] {
            let f = s.file_at("p-team", path).unwrap().unwrap();
            assert!(
                s.claim_write(&f.id, &format!("w-{path}"))
                    .unwrap()
                    .is_some()
            );
        }
        gone(&mut s, "p-team", "kept.md");
        save(&mut s, "p-team", "kept-too.md", "cc");
        let f = s.file_at("p-team", "kept-too.md").unwrap().unwrap();
        assert_eq!(f.held, Some(rules::project_file::HeldBack::NotShared));
    }

    fn other_repo(s: &mut crate::Store, name: &str) -> crate::RepositoryRow {
        s.ensure_repository(
            &crate::RepositorySpec {
                root_key: format!("path:/work/{name}"),
                name: name.into(),
            },
            T0,
        )
        .unwrap()
    }

    /// A project takes the team's id when it joins. The files a session read name the project
    /// too, with a foreign key: left on the old id, the commit failed and the project stayed
    /// `joining`. A shortcut that shows the project names it as well.
    #[test]
    fn a_project_that_takes_another_id_keeps_what_sessions_read_and_its_shortcuts() {
        use crate::sessions::tests::event;
        use rules::session::HookEvent;
        let mut s = store();
        let r = repo(&mut s);
        let mine = s.ensure_project(&r.id, &free, "p-mine", T0).unwrap();
        let session = s
            .apply_event(&event(HookEvent::Start, 1), T0)
            .unwrap()
            .session
            .unwrap();
        s.record_session_access(&session.id, &mine.id, "a.md", "read", "tool", T0)
            .unwrap();
        let web = other_repo(&mut s, "web");
        s.put_shortcut("sc-1", &web.id, &mine.id, "design/")
            .unwrap();

        // No project has the team's id yet: this one takes it.
        s.adopt_project(&mine.id, "p-team").unwrap();
        let read = s.session_access(&session.id).unwrap();
        assert_eq!(read.len(), 1);
        assert_eq!(
            (read[0].project_id.as_str(), read[0].path.as_str()),
            ("p-team", "a.md")
        );
        assert_eq!(s.shortcuts(&web.id).unwrap()[0].source_project_id, "p-team");

        // A project with the next id is already here: this one goes into it. A file of both is one
        // from then on: read first in the one, last in the other.
        let later = |ms| rules::Millis(T0.0 + ms);
        s.create_project("p-next", "next", "next").unwrap();
        s.record_session_access(&session.id, "p-next", "a.md", "read", "tool", later(10))
            .unwrap();
        // One that was only named to it here, and that it opened there.
        s.record_session_access(&session.id, "p-next", "c.md", "read", crate::BRIEFING, T0)
            .unwrap();
        s.record_session_access(&session.id, "p-team", "c.md", "read", "tool", later(5))
            .unwrap();
        s.record_session_access(&session.id, "p-team", "b.md", "write", "tool", T0)
            .unwrap();
        s.adopt_project("p-team", "p-next").unwrap();
        let mut read = s.session_access(&session.id).unwrap();
        assert!(read.iter().all(|a| a.project_id == "p-next"));
        read.sort_by(|a, b| a.path.cmp(&b.path));
        let read: Vec<_> = read
            .iter()
            .map(|a| (&*a.path, &*a.source, a.first_at.0 - T0.0, a.at.0 - T0.0))
            .collect();
        assert_eq!(
            read,
            [
                ("a.md", "tool", 0, 10),
                ("b.md", "tool", 0, 0),
                ("c.md", "tool", 5, 5)
            ]
        );
        assert_eq!(s.shortcuts(&web.id).unwrap()[0].source_project_id, "p-next");
    }

    /// A row from before the store kept when a file was first opened has only its last time. A file
    /// a session opened in the one project, and a later briefing named to it in the other, counts
    /// from when the session opened it: not from the briefing, which is only the row's last time.
    #[test]
    fn an_opening_without_a_first_time_counts_from_when_it_was_not_from_a_briefing() {
        use crate::sessions::tests::event;
        use rules::session::HookEvent;
        let mut s = store();
        s.create_project("p-own", "own", "own").unwrap();
        s.create_project("p-team", "team", "team").unwrap();
        let session = s
            .apply_event(&event(HookEvent::Start, 1), T0)
            .unwrap()
            .session
            .unwrap();
        let later = |ms| rules::Millis(T0.0 + ms);
        s.record_session_access(&session.id, "p-own", "a.md", "read", "tool", later(5))
            .unwrap();
        s.conn()
            .execute("UPDATE session_project_access SET first_at = NULL", [])
            .unwrap();
        let briefing = crate::BRIEFING;
        s.record_session_access(&session.id, "p-team", "a.md", "read", briefing, later(10))
            .unwrap();
        s.adopt_project("p-own", "p-team").unwrap();
        let read = s.session_access(&session.id).unwrap();
        let read: Vec<_> = read
            .iter()
            .map(|a| (&*a.source, a.first_at.0 - T0.0, a.at.0 - T0.0))
            .collect();
        assert_eq!(read, [("tool", 5, 10)]);
    }

    /// The team's list of shortcuts replaces this machine's copy. One made again has a new id
    /// and the same repository, project and folder as the one it replaces: the old one goes
    /// first, or the index that allows one active shortcut of a kind refuses the new one.
    #[test]
    fn a_shortcut_made_again_under_a_new_id_replaces_the_old_one() {
        use rules::project::ShortcutStatus;
        let mut s = store();
        let r = repo(&mut s);
        let shortcut = |id: &str, status| {
            let mut v = api::examples::shortcut(status);
            v.id = api::common::ShortcutId::new(id);
            v
        };
        s.save_shortcuts(&r.id, &[shortcut("sc-old", ShortcutStatus::Active)])
            .unwrap();
        // The old one is gone from the list.
        s.save_shortcuts(&r.id, &[shortcut("sc-new", ShortcutStatus::Active)])
            .unwrap();
        let ids: Vec<String> = s
            .shortcuts(&r.id)
            .unwrap()
            .into_iter()
            .map(|x| x.id)
            .collect();
        assert_eq!(ids, ["sc-new"]);
        // The old one is still listed, as removed, after the new one.
        s.save_shortcuts(
            &r.id,
            &[
                shortcut("sc-newer", ShortcutStatus::Active),
                shortcut("sc-new", ShortcutStatus::Removed),
            ],
        )
        .unwrap();
        let active: Vec<String> = s
            .shortcuts(&r.id)
            .unwrap()
            .into_iter()
            .filter(|x| x.status == ShortcutStatus::Active)
            .map(|x| x.id)
            .collect();
        assert_eq!(active, ["sc-newer"]);
    }

    #[test]
    fn detach_unlinks_local_repo_without_deleting_project() {
        let mut s = store();
        let r = repo(&mut s);
        let p = s.ensure_project(&r.id, &free, "p-local", T0).unwrap();
        assert_eq!(s.project_repositories(&p.id).unwrap(), vec![r.id.clone()]);
        let after = s.detach_repository_project(&r.id).unwrap();
        assert_eq!(after.id, p.id);
        assert!(s.project_repositories(&p.id).unwrap().is_empty());
        assert!(s.project_of(&r.id).unwrap().is_none());
    }

    #[test]
    fn delete_project_removes_project_and_unlinks_repos_safely() {
        let mut s = store();
        let r = repo(&mut s);
        let p = s.ensure_project(&r.id, &free, "p-del", T0).unwrap();
        let removed = s.delete_project(&p.id).unwrap();
        assert_eq!(removed.id, p.id);
        assert!(s.project(&p.id).is_err());
        assert!(s.project_of(&r.id).unwrap().is_none());
        // The repository itself stays tracked on this computer.
        assert!(s.repository(&r.id, T0).is_ok());
    }
    /// The team refused a share: the project is this machine's again and keeps why, until the
    /// next share.
    #[test]
    fn a_refused_share_is_kept_until_the_next_share() {
        use rules::project::ProjectHomeMove;
        use rules::{Code, Refusal};
        let mut s = store();
        s.create_project("p1", "plans", "plans").unwrap();
        s.project_home("p1", ProjectHomeMove::Share, Some("t1"))
            .unwrap();
        let why = Refusal::with_message(Code::NameTaken, "Another project has that name.");
        let p = s.project_share_refused("p1", &why).unwrap();
        assert_eq!(p.home, Home::Machine);
        assert_eq!(p.team_id, None);
        assert_eq!(
            p.share_refused,
            Some(
                serde_json::json!({"code": "name_taken", "message": "Another project has that name."})
            )
        );
        // Again: nothing changes.
        assert_eq!(s.project_share_refused("p1", &why).unwrap(), p);
        let p = s
            .project_home("p1", ProjectHomeMove::Share, Some("t2"))
            .unwrap();
        assert_eq!(p.home, Home::Joining);
        assert_eq!(p.share_refused, None);
    }
}
