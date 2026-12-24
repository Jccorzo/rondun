//! Whether what is new in a project goes to its team by itself ([`rules::project::Sending`]): the
//! one place that moves the stored word, `projects.sending`, and the one that reads it.
//!
//! ```text
//!              a repository in it left its team
//! by_itself ────────────────────────────────────▶ asks_first
//!           ◀────────────────────────────────────
//!              a person's yes, or its repositories are all in the team
//! ```
//!
//! While a project asks, each new content, new name and delete in it is held back as
//! `not_shared`: when it is recorded, and again before a write of it is claimed
//! (`project_files`), so nothing is sent whichever came first.

use crate::projects::{ProjectRow, get, of_repository};
use crate::{Result, StoreError};
use rules::project::{Sending, SendingMove, sending_of_both, sending_step};
use rules::repository::Home;
use rules::{ClosedList, Code, Refusal};
use rusqlite::{Transaction, params};

/// Whether a repository in the project of the row at hand is in that project's team here, or on its
/// way there, as a column.
pub(crate) const HAS_ONE_IN_THE_TEAM: &str = "EXISTS (SELECT 1 FROM project_repositories pr
     JOIN repositories r ON r.id = pr.repository_id
    WHERE pr.project_id = projects.id AND r.team_id = projects.team_id
      AND r.home IN ('joining', 'team'))";

/// The stored word: what the project does once it is in a team and nothing says otherwise. Whether
/// something goes now is [`ProjectRow::sending`].
pub(crate) fn stored(tx: &Transaction<'_>, project: &str) -> Result<Sending> {
    let word: String = tx.query_row(
        "SELECT sending FROM projects WHERE id = ?1",
        [project],
        |r| r.get(0),
    )?;
    crate::error::word(&word)
}

fn put(tx: &Transaction<'_>, project: &str, from: Sending, to: Sending) -> Result<()> {
    if from == to {
        return Ok(());
    }
    let changed = tx.execute(
        "UPDATE projects SET sending = ?3 WHERE id = ?1 AND sending = ?2",
        params![project, from.as_str(), to.as_str()],
    )?;
    if changed == 0 {
        return Err(StoreError::from(Refusal::new(Code::Stale)));
    }
    Ok(())
}

fn step(tx: &Transaction<'_>, project: &str, mv: SendingMove) -> Result<()> {
    let from = stored(tx, project)?;
    put(tx, project, from, sending_step(from, mv))
}

/// Whether what is new in the project waits for a person's yes.
pub(crate) fn asks_first(p: &ProjectRow) -> bool {
    p.sending == Some(Sending::AsksFirst)
}

/// `repository` left `team`, in this write, and goes to `another` in it, if there is one. Its
/// project asks from now on, if it is that team's; also one that is only on this machine now, which
/// the team may have again later. What is new in it and wasn't sent yet waits.
pub(crate) fn repository_left(
    tx: &Transaction<'_>,
    repository: &str,
    team: &str,
    another: Option<&str>,
) -> Result<()> {
    let Some(p) = of_repository(tx, repository)? else {
        return Ok(());
    };
    if p.team_id.as_deref().is_some_and(|its| its != team) {
        return Ok(());
    }
    let to_a_team = another.is_some() && crate::project_links::is_own_workspace(tx, team)?;
    step(tx, &p.id, SendingMove::RepositoryLeft { to_a_team })?;
    if asks_first(&get(tx, &p.id)?) {
        crate::project_files::hold_what_is_new(tx, &p.id)?;
    }
    Ok(())
}

/// A repository came into `project`, or into its team, or the project came into the team: when
/// every repository in it is in the team, it doesn't ask any more.
pub(crate) fn settle(tx: &Transaction<'_>, project: &str) -> Result<()> {
    let p = get(tx, project)?;
    if p.home != Home::Team || stored(tx, project)? == Sending::ByItself {
        return Ok(());
    }
    let (inside, others): (i64, i64) = tx.query_row(
        "SELECT count(*) FILTER (WHERE r.home = 'team' AND r.team_id = ?2),
                count(*) FILTER (WHERE NOT (r.home = 'team' AND r.team_id IS ?2))
           FROM project_repositories pr JOIN repositories r ON r.id = pr.repository_id
          WHERE pr.project_id = ?1",
        params![project, p.team_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if inside > 0 {
        let others_left = others > 0;
        step(tx, project, SendingMove::RepositoryJoined { others_left })?;
    }
    Ok(())
}

/// [`settle`] for the project of `repository`, if it is in one.
pub(crate) fn settle_of(tx: &Transaction<'_>, repository: &str) -> Result<()> {
    match of_repository(tx, repository)? {
        Some(p) => settle(tx, &p.id),
        None => Ok(()),
    }
}

/// A person shares `project`, or what waits in it.
pub(crate) fn shared(tx: &Transaction<'_>, project: &str) -> Result<()> {
    step(tx, project, SendingMove::Shared)
}

/// `from` becomes part of `to`.
pub(crate) fn becomes_one(tx: &Transaction<'_>, from: &str, to: &str) -> Result<()> {
    let (one, other) = (stored(tx, from)?, stored(tx, to)?);
    put(tx, to, other, sending_of_both(one, other))
}

#[cfg(test)]
mod tests {
    use crate::project_files::tests::{accepted, view};
    use crate::test_support::{T0, repo, store};
    use crate::{DiskChange, DiskStat, HeadSeen, Store, TeamCacheRow, WriteAnswer};
    use rules::project::{ProjectHomeMove, Sending};
    use rules::project_file::{FileSync, HeldBack, SyncMove, VersionSource};
    use rules::repository::{Home, HomeMove};

    const ASKS: Option<Sending> = Some(Sending::AsksFirst);
    const GOES: Option<Sending> = Some(Sending::ByItself);

    fn change(s: &mut Store, path: &str, sha256: Option<&str>) {
        let was = s.file_at("p", path).unwrap();
        let change = DiskChange {
            project: "p".into(),
            path: path.into(),
            new_id: path.into(),
            content: sha256.map(|sha| DiskStat {
                sha256: Some(sha.into()),
                size: 4,
                mtime_ns: 1,
                executable: false,
            }),
            seen: was.and_then(|f| f.disk_sha256),
            made_by: VersionSource::Folder,
            session: None,
        };
        s.record_change(&change, T0).unwrap();
    }

    fn save(s: &mut Store, path: &str, sha256: &str) {
        change(s, path, Some(sha256));
    }

    fn join(s: &mut Store, repository: &str, team: &str) {
        let pending_from_join = 0;
        s.write(T0, |tx| {
            crate::team::join_in(tx, repository, team, &[], Default::default(), T0)?;
            tx.execute("UPDATE outbox SET upload = 'accepted'", [])?;
            let repo = crate::repositories::get(tx, repository)?;
            crate::team::move_home(tx, &repo, HomeMove::JoinAnswered { pending_from_join })
        })
        .unwrap();
    }

    /// The repository `app` and its project `p`, both in `team`; and what the server took.
    fn in_team(team: &str) -> (Store, String) {
        let mut s = store();
        let teams = ["t", "u", "own"].map(|id| TeamCacheRow {
            id: id.into(),
            name: id.into(),
            role: rules::people::Role::Member,
            is_personal: id == "own",
            updated_at: T0,
            cloud: None,
        });
        s.save_teams(&teams, T0).unwrap();
        let r = repo(&mut s).id;
        s.ensure_project(&r, &|_: &str| false, "p", T0).unwrap();
        join(&mut s, &r, team);
        s.project_home("p", ProjectHomeMove::Share, Some(team))
            .unwrap();
        s.project_home("p", ProjectHomeMove::Joined, None).unwrap();
        assert_eq!(s.project("p").unwrap().sending, GOES);
        (s, r)
    }

    /// The server took what is in `path` as its version 1.
    fn sent(s: &mut Store, path: &str, sha256: &str) {
        save(s, path, sha256);
        let write = format!("w-{path}");
        s.claim_write(path, &write).unwrap().unwrap();
        accepted(s, &write, &view(path, path, 1, Some(sha256))).unwrap();
        assert_eq!(state(s, path), (FileSync::Synced, None));
    }

    fn state(s: &mut Store, path: &str) -> (FileSync, Option<HeldBack>) {
        let f = s.file_at("p", path).unwrap().unwrap();
        (f.sync, f.held)
    }

    const WAITS: (FileSync, Option<HeldBack>) = (FileSync::HeldBack, Some(HeldBack::NotShared));

    /// Whoever ended it, the person or the team, and whichever left first, the repository or the
    /// project: once the project is the team's here, what is new in it waits.
    #[test]
    fn whoever_ends_it_and_in_any_order_the_project_asks() {
        for by_the_team in [false, true] {
            let leave = |s: &mut Store, r: &str| match by_the_team {
                true => s.not_a_member(r, T0).unwrap(),
                false => s.leave(r, T0).unwrap(),
            };
            let (mut s, r) = in_team("t");
            leave(&mut s, &r);
            assert_eq!(s.project("p").unwrap().sending, ASKS);
            leave(&mut s, &r);
            assert_eq!(s.project("p").unwrap().sending, ASKS, "once more");

            let (mut s, r) = in_team("t");
            for mv in [ProjectHomeMove::Leave, ProjectHomeMove::LeftCleared] {
                s.project_home("p", mv, None).unwrap();
            }
            assert_eq!(s.project("p").unwrap().sending, None, "nothing goes");
            leave(&mut s, &r);
            s.project_home("p", ProjectHomeMove::BackInTeam, Some("t"))
                .unwrap();
            assert_eq!(s.project("p").unwrap().sending, ASKS);
            save(&mut s, "new.md", "a1");
            assert_eq!(state(&mut s, "new.md"), WAITS);
        }
    }

    /// What was saved and not sent yet when it left waits. A write that was claimed is finished,
    /// and what came into its file since then waits.
    #[test]
    fn what_was_not_on_its_way_waits_and_a_claimed_write_is_finished() {
        let (mut s, r) = in_team("t");
        sent(&mut s, "deleted.md", "d1");
        change(&mut s, "deleted.md", None);
        save(&mut s, "saved.md", "s1");
        save(&mut s, "claimed.md", "c1");
        let claimed = s.claim_write("claimed.md", "w-1").unwrap();
        s.leave(&r, T0).unwrap();
        assert_eq!(state(&mut s, "saved.md"), WAITS);
        assert_eq!(state(&mut s, "deleted.md"), WAITS);
        assert_eq!(s.claim_write("claimed.md", "w-2").unwrap(), claimed);
        save(&mut s, "claimed.md", "c2");
        assert_eq!(state(&mut s, "claimed.md").0, FileSync::Pending);
        let taken = view("claimed.md", "claimed.md", 1, Some("c1"));
        s.settle_write(
            "w-1",
            SyncMove::Accepted {
                disk_is_what_was_sent: false,
            },
            &WriteAnswer::Stored(taken),
        )
        .unwrap();
        assert_eq!(s.claim_write("claimed.md", "w-3").unwrap(), None);
        assert_eq!(state(&mut s, "claimed.md"), WAITS);
        assert!(s.content_waits("p", 4, Some("c2")).unwrap());

        assert_eq!(s.share_waiting("p").unwrap(), 3);
        for path in ["claimed.md", "deleted.md", "saved.md"] {
            let w = s.claim_write(path, &format!("y-{path}")).unwrap();
            assert!(w.is_some(), "{path}");
        }
        assert_eq!(s.project("p").unwrap().sending, GOES);
    }

    /// A delete waits for a yes, and the team deletes the file too: nothing is left to say yes to.
    #[test]
    fn a_delete_that_waits_ends_when_the_team_deletes_the_file_too() {
        let (mut s, r) = in_team("t");
        sent(&mut s, "a.md", "a1");
        s.leave(&r, T0).unwrap();
        change(&mut s, "a.md", None);
        assert_eq!(state(&mut s, "a.md"), WAITS);
        let seen = s
            .record_head("p", &view("a.md", "a.md", 2, None), false)
            .unwrap();
        assert!(matches!(seen, HeadSeen::Later(_)), "{seen:?}");
        assert_eq!(s.claim_write("a.md", "w-9").unwrap(), None);
        assert_eq!(state(&mut s, "a.md"), (FileSync::Synced, None));
    }

    /// Back in the team, the project doesn't ask any more. In another team, it does: its files
    /// never went there.
    #[test]
    fn only_its_own_team_ends_the_asking() {
        let (mut s, r) = in_team("t");
        s.leave(&r, T0).unwrap();
        join(&mut s, &r, "u");
        assert_eq!(s.project("p").unwrap().sending, ASKS);
        // Out of the other one again: that one isn't the project's.
        s.leave(&r, T0).unwrap();
        s.share_waiting("p").unwrap();
        join(&mut s, &r, "u");
        s.leave(&r, T0).unwrap();
        assert_eq!(s.project("p").unwrap().sending, GOES);

        let (mut s, r) = in_team("t");
        s.leave(&r, T0).unwrap();
        join(&mut s, &r, "t");
        assert_eq!(s.project("p").unwrap().sending, GOES);
    }

    /// Out of the person's own workspace into a team, in one write: what is in the workspace's
    /// project goes on, because nobody else sees it. Out of a team, it asks.
    #[test]
    fn the_own_workspace_goes_on_when_its_repository_goes_to_a_team() {
        for (from, sending) in [("own", GOES), ("t", ASKS)] {
            let (mut s, r) = in_team(from);
            let answer = rules::attention::TeamCopyAnswer::Team;
            s.answer_team_copy(&r, answer, Some("u"), Default::default(), T0)
                .unwrap();
            assert_eq!(s.repository(&r, T0).unwrap().home, Home::Joining);
            assert_eq!(s.project("p").unwrap().sending, sending, "{from}");
        }
        let (mut s, r) = in_team("own");
        s.leave(&r, T0).unwrap();
        assert_eq!(s.project("p").unwrap().sending, ASKS);
    }

    /// Two projects become one: when the one kept here asks, the one they become does.
    #[test]
    fn a_project_that_becomes_part_of_one_that_asks_asks() {
        let (mut s, r) = in_team("t");
        s.leave(&r, T0).unwrap();
        s.create_project("q", "notes", "notes").unwrap();
        s.adopt_project("q", "p").unwrap();
        assert_eq!(s.project("p").unwrap().sending, ASKS);
    }
}
