//! Project files in a cloud sandbox (plan 07, 6.3 and 6.4): what the server said of the
//! sandbox's cloud key, kept so the pass reads the projects as it does on a laptop. Owner: the
//! files-hook area, in the store area's crate.

use crate::{Result, Store};
use rules::Millis;
use rules::project::ShortcutStatus;
use rules::repository::Home;
use rusqlite::params;

/// What a sandbox keeps of its cloud key's scope.
pub struct CloudProjects<'a> {
    /// The store's id of the checkout's repository.
    pub repository: &'a str,
    /// The key's team.
    pub team: &'a str,
    /// The repository's project.
    pub project: &'a api::project::ProjectRef,
    /// Every shortcut of the repository the server listed, with its status now.
    pub shortcuts: &'a [api::project::ShortcutView],
    /// A project's folder, a full path, from its name.
    pub folder: &'a dyn Fn(&str) -> String,
}

impl Store {
    /// Makes the store say what the server said of a sandbox's key, in one transaction:
    /// - the repository's project is a team project, followed, read-write, in its folder, and
    ///   the repository's project here;
    /// - the source of each active shortcut is a team project, followed, read-only, in its
    ///   folder;
    /// - the repository's shortcuts are the server's list.
    ///
    /// The same answer again changes nothing. A project that was read-only here and is now the
    /// repository's own becomes read-write, and the other way round. A project of this machine
    /// (not a team's) with the same id is left alone.
    pub fn keep_cloud_projects(&mut self, c: &CloudProjects<'_>, now: Millis) -> Result<()> {
        self.write(now, |tx| {
            let own = (c.project.id.as_str(), c.project.name.as_str(), false);
            let sources = c
                .shortcuts
                .iter()
                .filter(|s| s.status.known() == Some(ShortcutStatus::Active))
                .filter(|s| s.source.id != c.project.id)
                .map(|s| (s.source.id.as_str(), s.source.name.as_str(), true));
            for (id, name, read_only) in std::iter::once(own).chain(sources) {
                tx.execute(
                    "INSERT INTO projects (id, name, home, team_id, read_only, folder)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT (id) DO UPDATE SET name = excluded.name,
                       read_only = excluded.read_only, folder = excluded.folder
                     WHERE home = excluded.home AND team_id = excluded.team_id
                       AND (name, read_only, folder)
                           IS NOT (excluded.name, excluded.read_only, excluded.folder)",
                    params![
                        id,
                        name,
                        rules::ClosedList::as_str(Home::Team),
                        c.team,
                        i64::from(read_only),
                        (c.folder)(name)
                    ],
                )?;
            }
            tx.execute(
                "INSERT INTO project_repositories (repository_id, project_id) VALUES (?1, ?2)
                 ON CONFLICT (repository_id) DO UPDATE SET project_id = excluded.project_id
                 WHERE project_id IS NOT excluded.project_id",
                params![c.repository, c.project.id.as_str()],
            )?;
            crate::projects::save_shortcuts(tx, c.repository, c.shortcuts)
        })
    }

    /// Whether to tell this session where the project files are now: true once per session,
    /// for the first event that asks (plan 07, 4.5), and once more each time it holds another
    /// work item (`item`), so it hears of that item's plan. The guard is in the write, so two hooks at
    /// once can't both say it.
    pub fn take_files_line(
        &mut self,
        session: &str,
        item: Option<&str>,
        now: Millis,
    ) -> Result<bool> {
        self.write(now, |tx| {
            let taken = tx.execute(
                "UPDATE sessions SET files_line_at = coalesce(files_line_at, ?2),
                   files_line_item = coalesce(?3, files_line_item)
                 WHERE id = ?1
                   AND (files_line_at IS NULL OR (?3 IS NOT NULL AND files_line_item IS NOT ?3))",
                params![session, now.0, item],
            )?;
            Ok(taken == 1)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::CloudProjects;
    use crate::test_support::{T0, repo, store};
    use api::project::{ProjectRef, ShortcutView};
    use api::{ProjectId, RepositoryId, ShortcutId};
    use rules::Millis;
    use rules::project::ShortcutStatus;
    use rules::repository::Home;

    fn folder(name: &str) -> String {
        format!("/work/app/.agent-sync/files/{name}")
    }

    fn project(id: &str, name: &str) -> ProjectRef {
        ProjectRef {
            id: ProjectId::new(id),
            name: name.into(),
        }
    }

    fn shortcut(
        id: &str,
        source: ProjectRef,
        prefix: &str,
        status: ShortcutStatus,
    ) -> ShortcutView {
        ShortcutView {
            id: ShortcutId::new(id),
            repository: RepositoryId::new("srv-repo"),
            source,
            prefix: prefix.into(),
            status: status.into(),
            created_by: None,
            created_at: T0.into(),
            actions: Vec::new(),
        }
    }

    /// A removed shortcut stays removed: an answer read before the removal, kept after it,
    /// never brings it back (`rules::project::shortcut_step` has no move out of `removed`).
    #[test]
    fn a_stale_list_never_brings_a_removed_shortcut_back() {
        let mut s = store();
        let r = repo(&mut s);
        let lib = || project("p-lib", "lib");
        s.save_shortcuts(
            &r.id,
            &[shortcut("sc-1", lib(), "", ShortcutStatus::Active)],
        )
        .unwrap();
        s.save_shortcuts(
            &r.id,
            &[shortcut("sc-1", lib(), "", ShortcutStatus::Removed)],
        )
        .unwrap();
        s.save_shortcuts(
            &r.id,
            &[shortcut("sc-1", lib(), "", ShortcutStatus::Active)],
        )
        .unwrap();
        let all = s.shortcuts(&r.id).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].status, ShortcutStatus::Removed);
    }

    #[test]
    fn a_sandbox_keeps_its_keys_projects_and_again_changes_nothing() {
        let mut s = store();
        let r = repo(&mut s);
        // An earlier start kept the shortcut's source read-only, already fetched to change 12.
        s.conn()
            .execute(
                "INSERT INTO projects (id, name, home, team_id, read_only, folder, cursor)
                 VALUES ('p-lib', 'lib', 'team', 'team-1', 1, ?1, 12)",
                [folder("lib")],
            )
            .unwrap();
        // A project of this machine with another repository: never touched.
        s.conn()
            .execute(
                "INSERT INTO projects (id, name, folder) VALUES ('p-notes', 'notes', 'notes')",
                [],
            )
            .unwrap();
        let shop = project("p-shop", "shop");
        let shortcuts = [
            shortcut(
                "sc-1",
                project("p-lib", "lib"),
                "docs/",
                ShortcutStatus::Active,
            ),
            shortcut("sc-2", project("p-old", "old"), "", ShortcutStatus::Lapsed),
        ];
        let keep = CloudProjects {
            repository: &r.id,
            team: "team-1",
            project: &shop,
            shortcuts: &shortcuts,
            folder: &folder,
        };
        s.keep_cloud_projects(&keep, T0).unwrap();
        let first = s.projects().unwrap();
        let own = s
            .project_of(&r.id)
            .unwrap()
            .expect("the repository's project");
        assert_eq!(own.id, "p-shop");
        assert_eq!(own.home, Home::Team);
        assert_eq!(own.team_id.as_deref(), Some("team-1"));
        assert!(!own.read_only);
        assert_eq!(own.folder, folder("shop"));
        let lib = s.project("p-lib").unwrap();
        assert!(lib.read_only);
        assert_eq!(lib.cursor, 12, "what was fetched stays fetched");
        // A lapsed shortcut's source isn't kept; the shortcut is, as the server said.
        assert!(s.project("p-old").is_err());
        let kept: Vec<_> = s
            .shortcuts(&r.id)
            .unwrap()
            .into_iter()
            .map(|sc| (sc.id, sc.status))
            .collect();
        assert_eq!(
            kept,
            [
                ("sc-1".to_owned(), ShortcutStatus::Active),
                ("sc-2".to_owned(), ShortcutStatus::Lapsed)
            ]
        );
        assert_eq!(s.project("p-notes").unwrap().home, Home::Machine);

        // The same answer again: nothing moves.
        s.keep_cloud_projects(&keep, T0).unwrap();
        assert_eq!(s.projects().unwrap(), first);

        // The repository is moved to the shortcut's project, and the shortcut is gone: the
        // project becomes read-write here; p-shop stays as it was.
        let lib_ref = project("p-lib", "lib");
        let moved = CloudProjects {
            project: &lib_ref,
            shortcuts: &[],
            ..keep
        };
        s.keep_cloud_projects(&moved, T0).unwrap();
        assert!(!s.project("p-lib").unwrap().read_only);
        assert_eq!(s.project_of(&r.id).unwrap().unwrap().id, "p-lib");
        assert!(s.shortcuts(&r.id).unwrap().is_empty());
    }

    #[test]
    fn a_session_is_told_where_the_files_are_once() {
        let mut s = store();
        let r = repo(&mut s);
        for id in ["sess-1", "sess-2"] {
            s.conn()
                .execute(
                    "INSERT INTO sessions (id, repository_id, agent, external_id,
                       machine_id, state, started_at, last_event_at, last_event_seq, fresh_until)
                     VALUES (?1, ?2, 'cursor', ?1, 'mach-1', 'working', 1, 1, 1, 9)",
                    [id, r.id.as_str()],
                )
                .unwrap();
        }
        assert!(s.take_files_line("sess-1", None, T0).unwrap());
        assert!(!s.take_files_line("sess-1", None, Millis(T0.0 + 1)).unwrap());
        assert!(s.take_files_line("sess-2", None, T0).unwrap());
        assert!(!s.take_files_line("no-such-session", None, T0).unwrap());
        // A session that takes an item is told again, once, with that item's plan.
        assert!(
            s.take_files_line("sess-1", Some("item-42"), Millis(T0.0 + 2))
                .unwrap()
        );
        assert!(
            !s.take_files_line("sess-1", Some("item-42"), Millis(T0.0 + 3))
                .unwrap()
        );
        assert!(!s.take_files_line("sess-1", None, Millis(T0.0 + 4)).unwrap());
        assert!(
            s.take_files_line("sess-1", Some("item-7"), Millis(T0.0 + 5))
                .unwrap()
        );
    }
}
