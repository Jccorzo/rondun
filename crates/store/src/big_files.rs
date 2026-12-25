//! Big project files on this machine: what the team's newest version is, whether a file whose
//! bytes are in the bucket is in the folder (`rules::project_presence`), the bytes going between
//! this machine and the bucket, and the machine's "fetch by itself up to" setting.
//!
//! A presence moves only by `rules::project_presence::presence_step`, with the old presence in
//! the `WHERE`: no row changed is `stale`. A file `not_here` or `coming` is not on disk, and its
//! base is the team's newest version, so the scan never reads its absence as a delete and the
//! fetch of database files never picks it up.

use crate::project_files::{
    FileRow, NewVersion, add_version, clean, find, get, rearm_quota_refused, stale,
};
use crate::{DiskStat, Result, Store};
use api::project::ProjectFileView;
use rules::project_file::{FileStatus, HeldBack, Place, VersionKind, VersionSource, place_for};
use rules::project_presence::{
    FetchFailure, Presence, PresenceMove, TransferDirection, check_fetch_up_to,
    fetches_again_by_itself, fetches_by_itself, first_presence, presence_step,
};
use rules::{ClosedList, Code, Millis, Refusal};
use rusqlite::{OptionalExtension, Transaction, params};

/// This machine's settings of project files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FilesSettingsRow {
    pub version: i64,
    /// Fetch a file in the bucket by itself up to this many bytes.
    pub fetch_up_to: i64,
}

/// A transfer that starts, or goes on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransferStart<'a> {
    pub file: &'a str,
    pub direction: TransferDirection,
    /// The version fetched; 0 for a file being sent.
    pub version: i64,
    pub sha256: &'a str,
    pub total: i64,
    pub done: i64,
}

/// The bytes of one big file going now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransferRow {
    pub file_id: String,
    pub project_id: String,
    pub path: String,
    pub direction: TransferDirection,
    /// The version fetched; 0 for a file being sent.
    pub version: i64,
    pub sha256: String,
    pub done_bytes: i64,
    pub total_bytes: i64,
    pub started_at: Millis,
}

pub(crate) fn settings(tx: &Transaction<'_>) -> Result<FilesSettingsRow> {
    Ok(tx.query_row(
        "SELECT version, fetch_up_to FROM files_settings WHERE one = 1",
        [],
        |r| {
            Ok(FilesSettingsRow {
                version: r.get(0)?,
                fetch_up_to: r.get(1)?,
            })
        },
    )?)
}

/// Whether `v` is the file as it is now, and not a delete.
fn is_live(v: &ProjectFileView) -> bool {
    v.status.known() == Some(FileStatus::Live) && v.kind.known() != Some(VersionKind::Delete)
}

/// Where the bytes of the version `v` are. A version without `stored` is in the database (an older
/// server); a delete is nowhere.
pub(crate) fn place_of(v: &ProjectFileView) -> Option<Place> {
    let live = is_live(v);
    match v.stored.as_ref().filter(|_| live) {
        Some(s) => s.place.known(),
        None if live => Some(v.size.map_or(Place::Database, |z| place_for(z.max(0) as u64))),
        None => None,
    }
    // A server that says the bytes are in the bucket of a file of 1 MiB or less, or a word this
    // version doesn't know: the size decides.
    .or_else(|| live.then(|| place_for(v.size.unwrap_or(0).max(0) as u64)))
}

/// Keeps what the server says the version `v` is, when it is the file's newest known version:
/// its size, where its bytes are, its kind, media type, facts and previews. A delete has none of it.
pub(crate) fn note_stored(tx: &Transaction<'_>, id: &str, v: &ProjectFileView) -> Result<()> {
    let live = is_live(v);
    let s = v.stored.as_ref().filter(|_| live);
    let place = place_of(v);
    let facts = s
        .and_then(|s| s.facts.as_ref())
        .map(serde_json::to_string)
        .transpose()?;
    // Only a file whose newest version is in the bucket has a presence: one whose newest moved
    // to the database (or is a delete) loses it first, by the same rule as `settle_presence`.
    if place != Some(Place::Bucket) {
        let r = get(tx, id)?;
        if r.head_version == v.version {
            leave_bucket(tx, &r)?;
        }
    }
    tx.execute(
        "UPDATE project_files SET head_size = ?3, head_place = ?4, head_kind = ?5,
           head_media_type = ?6, head_facts = ?7, head_preview = ?8
         WHERE id = ?1 AND head_version = ?2",
        params![
            id,
            v.version,
            v.size.filter(|_| live),
            place.map(|p| p.as_str()),
            s.and_then(|s| s.kind.as_ref())
                .and_then(|k| k.known())
                .map(|k| k.as_str()),
            s.and_then(|s| s.media_type.clone()),
            facts,
            s.and_then(|s| s.preview.as_ref())
                .and_then(|p| p.known())
                .map(|p| p.as_str()),
        ],
    )?;
    Ok(())
}

/// Puts a file's presence in step with its newest version, after the head moved:
///
/// - newest in the bucket: a file with a presence keeps it (`NewVersion`); one on disk is
///   `here`; one that never was, or that went with a delete which the team dropped for this
///   version, is `coming` or `not_here` (`first_presence`). One not in the folder takes the
///   team's newest as its base;
/// - newest in the database, or a delete: no presence. One that was not in the folder is then
///   a file that never was here (to fetch as any), or one deleted.
pub(crate) fn settle_presence(tx: &Transaction<'_>, id: &str, sandbox: bool) -> Result<()> {
    let r = get(tx, id)?;
    let in_bucket = r.head_place == Some(Place::Bucket) && !r.head_deleted && r.head_version > 0;
    if !in_bucket {
        return leave_bucket(tx, &r);
    }
    // A version newer than one whose fetch failed for good: that failure no longer counts.
    let failure_passed = r.fetch_failed_version.is_some()
        && fetches_again_by_itself(r.fetch_failed_version, r.head_version);
    let went = r.presence == Some(Presence::Here) && !r.on_disk && clean(&r);
    let next = match r.presence.filter(|_| !went) {
        Some(p) if failure_passed => {
            let p = presence_step(p, PresenceMove::NewVersion)?;
            let by_itself = fetches_by_itself(
                r.head_size.unwrap_or(0).max(0) as u64,
                settings(tx)?.fetch_up_to,
                sandbox,
            );
            presence_step(p, PresenceMove::NewerThanFailed { by_itself })?
        }
        Some(p) => presence_step(p, PresenceMove::NewVersion)?,
        None if r.on_disk => Presence::Here,
        None => first_presence(
            r.head_size.unwrap_or(0).max(0) as u64,
            settings(tx)?.fetch_up_to,
            sandbox,
        ),
    };
    tx.execute(
        "UPDATE project_files SET presence = ?2 WHERE id = ?1",
        params![id, next.as_str()],
    )?;
    if failure_passed {
        clear_failure(tx, id)?;
    }
    if matches!(next, Presence::NotHere | Presence::Coming) && clean(&r) && !r.on_disk {
        tx.execute(
            "UPDATE project_files SET base_version = head_version, base_sha256 = head_sha256,
               base_deleted = 0 WHERE id = ?1",
            [id],
        )?;
    }
    Ok(())
}

/// A file whose newest version is not in the bucket (in the database, or a delete) has no
/// presence. One that was not in the folder is then a file that never was here (to fetch as
/// any), or one deleted; a fetch of it stops.
pub(crate) fn leave_bucket(tx: &Transaction<'_>, r: &FileRow) -> Result<()> {
    if r.presence.is_none() {
        return Ok(());
    }
    let away = matches!(r.presence, Some(Presence::NotHere | Presence::Coming));
    if away && clean(r) && !r.on_disk {
        if r.head_deleted {
            tx.execute(
                "UPDATE project_files SET presence = NULL, base_version = head_version,
                   base_sha256 = NULL, base_deleted = 1 WHERE id = ?1",
                [&r.id],
            )?;
        } else {
            tx.execute(
                "UPDATE project_files SET presence = NULL, base_version = 0,
                   base_sha256 = NULL, base_deleted = 0 WHERE id = ?1",
                [&r.id],
            )?;
        }
    } else {
        tx.execute(
            "UPDATE project_files SET presence = NULL WHERE id = ?1",
            [&r.id],
        )?;
    }
    clear_failure(tx, &r.id)?;
    end_getting(tx, &r.id)
}

/// The file has no version whose fetch failed for good.
fn clear_failure(tx: &Transaction<'_>, id: &str) -> Result<()> {
    tx.execute(
        "UPDATE project_files SET fetch_failed = NULL, fetch_failed_version = NULL WHERE id = ?1",
        [id],
    )?;
    Ok(())
}

fn end_getting(tx: &Transaction<'_>, id: &str) -> Result<()> {
    tx.execute(
        "DELETE FROM file_transfers WHERE file_id = ?1 AND direction = ?2",
        params![id, TransferDirection::Getting.as_str()],
    )?;
    Ok(())
}

/// Moves a presence with the rule, `WHERE presence = <from>`. No row changed: `stale`.
fn move_presence(
    tx: &Transaction<'_>,
    r: &FileRow,
    mv: PresenceMove,
    set: &str,
) -> Result<Presence> {
    let Some(from) = r.presence else {
        return Err(Refusal::with_message(
            Code::WrongState,
            "This file is kept in the database: it is always on this machine.",
        )
        .into());
    };
    let to = presence_step(from, mv)?;
    let n = tx.execute(
        &format!("UPDATE project_files SET presence = ?2{set} WHERE id = ?1 AND presence = ?3"),
        params![r.id, to.as_str(), from.as_str()],
    )?;
    if n == 0 {
        return Err(stale("This file changed meanwhile."));
    }
    Ok(to)
}

impl Store {
    /// This machine's settings of project files.
    pub fn files_settings(&mut self) -> Result<FilesSettingsRow> {
        self.read(Millis::ZERO, settings)
    }

    /// Changes "fetch by itself up to" (`rules::project_presence::check_fetch_up_to`). Another
    /// `seen_version` than the one now is `stale`. The new setting applies to files seen from
    /// now on; a file already not here stays so until it is asked for.
    pub fn change_files_settings(
        &mut self,
        seen_version: i64,
        fetch_up_to: i64,
    ) -> Result<FilesSettingsRow> {
        check_fetch_up_to(fetch_up_to)?;
        self.write(Millis::ZERO, |tx| {
            let n = tx.execute(
                "UPDATE files_settings SET fetch_up_to = ?1, version = version + 1
                 WHERE one = 1 AND version = ?2",
                params![fetch_up_to, seen_version],
            )?;
            if n == 0 {
                return Err(stale("These settings changed meanwhile. Read them again."));
            }
            settings(tx)
        })
    }

    /// Whether the project's team server keeps big files (its `ProjectView` has `bucket`). When
    /// it starts to, a big file held back as `too_large` whose bytes were read is sent; one
    /// never read is read by the next scan.
    pub fn set_project_bucket(&mut self, project: &str, bucket: bool) -> Result<bool> {
        self.write(Millis::ZERO, |tx| {
            let n = tx
                .prepare_cached("UPDATE projects SET bucket = ?2 WHERE id = ?1 AND bucket <> ?2")?
                .execute(params![project, i64::from(bucket)])?;
            if n > 0 && bucket {
                tx.execute(
                    "UPDATE project_files SET sync = 'pending', held = NULL
                     WHERE project_id = ?1 AND sync = 'held_back' AND held = ?2
                       AND disk = 'present' AND disk_sha256 IS NOT NULL",
                    params![project, HeldBack::TooLarge.as_str()],
                )?;
            }
            Ok(n > 0)
        })
    }

    /// The big files the team's bucket refused for room (`quota_full`) wait to be sent again.
    pub fn rearm_bucket_refused(&mut self, project: &str) -> Result<usize> {
        self.write(Millis::ZERO, |tx| rearm_quota_refused(tx, project, true))
    }

    /// The previews of a file's version `version` moved on the server (this machine sent them,
    /// or said they couldn't be made), with the facts it now keeps: kept while it is still the
    /// newest. Facts left out stay as they were.
    pub fn set_head_preview(
        &mut self,
        id: &str,
        version: i64,
        state: rules::project_media::PreviewState,
        facts: Option<&api::project_media::FileFacts>,
    ) -> Result<()> {
        let facts = facts.map(serde_json::to_string).transpose()?;
        self.write(Millis::ZERO, |tx| {
            tx.execute(
                "UPDATE project_files SET head_preview = ?3, head_facts = COALESCE(?4, head_facts)
                 WHERE id = ?1 AND head_version = ?2",
                params![id, version, state.as_str(), facts],
            )?;
            Ok(())
        })
    }

    /// Get: a file not here is fetched (`not_here → coming`). Asking again is fine. A version
    /// whose fetch failed for good is tried again: for a file here, by the next pass.
    pub fn get_asked(&mut self, id: &str) -> Result<FileRow> {
        self.write(Millis::ZERO, |tx| {
            let r = get(tx, id)?;
            if r.presence == Some(Presence::Here) && r.on_disk {
                clear_failure(tx, id)?;
                return get(tx, id);
            }
            move_presence(tx, &r, PresenceMove::GetAsked, "")?;
            clear_failure(tx, id)?;
            get(tx, id)
        })
    }

    /// Cancel: the fetch stops (`coming → not_here`). The part fetched is the core's to remove.
    pub fn cancel_get(&mut self, id: &str) -> Result<FileRow> {
        self.write(Millis::ZERO, |tx| {
            let r = get(tx, id)?;
            move_presence(tx, &r, PresenceMove::Cancelled, "")?;
            end_getting(tx, id)?;
            get(tx, id)
        })
    }

    /// The fetch of `version` failed for good (`why`): a file coming stays not here, a file
    /// here keeps the version it has. Nothing in the folder changed. That version isn't fetched
    /// by itself again (`rules::project_presence::fetches_again_by_itself`); a Get tries again.
    pub fn fetch_failed(&mut self, id: &str, version: i64, why: FetchFailure) -> Result<FileRow> {
        self.write(Millis::ZERO, |tx| {
            let r = get(tx, id)?;
            if r.presence == Some(Presence::Coming) {
                move_presence(tx, &r, PresenceMove::FetchFailed, "")?;
            }
            if r.presence.is_some() && version > 0 {
                tx.execute(
                    "UPDATE project_files SET fetch_failed = ?2, fetch_failed_version = ?3
                     WHERE id = ?1",
                    params![id, why.as_str(), version],
                )?;
            }
            end_getting(tx, id)?;
            get(tx, id)
        })
    }

    /// Free, first step: a file here with no changes unsent is `going`. Refused, with the
    /// rule's sentence, for a file with unsent changes: Free never touches one.
    pub fn free_asked(&mut self, id: &str) -> Result<FileRow> {
        self.write(Millis::ZERO, |tx| {
            let r = get(tx, id)?;
            let unsent = r.unsent();
            move_presence(tx, &r, PresenceMove::FreeAsked { unsent }, "")?;
            get(tx, id)
        })
    }

    /// Free, last step: the file is out of the folder (`going → not_here`). Its base is the
    /// team's newest: nothing was lost, and nothing is sent.
    pub fn freed(&mut self, id: &str, now: Millis) -> Result<FileRow> {
        self.write(now, |tx| {
            let r = get(tx, id)?;
            if r.unsent() {
                return Err(Refusal::with_message(
                    Code::WrongState,
                    rules::project_presence::UNSENT_NOT_FREED,
                )
                .into());
            }
            move_presence(
                tx,
                &r,
                PresenceMove::Freed,
                ", disk = 'gone', disk_sha256 = NULL, disk_size = NULL, disk_mtime_ns = NULL,
                   base_version = head_version, base_sha256 = head_sha256, base_deleted = 0,
                   fetch_failed = NULL, fetch_failed_version = NULL",
            )?;
            get(tx, id)
        })
    }

    /// A fetched version of a file that was not here is in the folder now (`coming → here`):
    /// `WHERE` it is still the version the row waits for. `session`: the agent session that
    /// wrote it, as the server says.
    pub fn arrived(
        &mut self,
        id: &str,
        version: i64,
        on_disk: &DiskStat,
        session: Option<&str>,
        now: Millis,
    ) -> Result<FileRow> {
        self.write(now, |tx| {
            let r = get(tx, id)?;
            let Some(sha) = on_disk.sha256.as_deref() else {
                return Err(crate::project_files::bad("A fetched file has its SHA-256."));
            };
            if r.base_version != version || r.base_sha256.as_deref() != Some(sha) || r.on_disk {
                return Err(stale("The team has a newer version: fetch that one."));
            }
            let Some(from) = r.presence else {
                return Err(stale("This file is not in the bucket any more."));
            };
            let to = presence_step(from, PresenceMove::Arrived)?;
            let n = tx.execute(
                "UPDATE project_files SET presence = ?2, disk = 'present', disk_sha256 = ?4,
                   disk_size = ?5, disk_mtime_ns = ?6, executable = ?7, changed_at = ?8
                 WHERE id = ?1 AND presence = ?3 AND disk = 'gone' AND base_version = ?9
                   AND base_sha256 = ?4",
                params![
                    id,
                    to.as_str(),
                    from.as_str(),
                    sha,
                    on_disk.size,
                    on_disk.mtime_ns,
                    i64::from(on_disk.executable),
                    now.0,
                    version
                ],
            )?;
            if n == 0 {
                return Err(stale("This file changed meanwhile."));
            }
            clear_failure(tx, id)?;
            add_version(
                tx,
                id,
                NewVersion {
                    kind: VersionKind::Write,
                    content: Some((sha, on_disk.size, on_disk.executable)),
                    at: now,
                    made_by: VersionSource::Team,
                    session,
                    server_version: Some(version),
                },
            )?;
            end_getting(tx, id)?;
            get(tx, id)
        })
    }

    /// The upload of a write was given up (the file changed or went away before it was sent,
    /// or the server let the upload go): the write is dropped, and the file waits to be sent
    /// again, with a new id, as it is then.
    pub fn drop_write(&mut self, write_id: &str) -> Result<Option<FileRow>> {
        self.write(Millis::ZERO, |tx| {
            let id: Option<String> = tx
                .query_row(
                    "SELECT id FROM project_files WHERE write_id = ?1",
                    [write_id],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(id) = id else {
                return Ok(None);
            };
            tx.execute(
                "UPDATE project_files SET write_id = NULL, write_sha256 = NULL, write_base = NULL,
                   write_executable = NULL, write_size = NULL
                 WHERE id = ?1 AND write_id = ?2 AND sync IN ('pending', 'held_back')",
                params![id, write_id],
            )?;
            tx.execute(
                "DELETE FROM file_transfers WHERE file_id = ?1 AND direction = ?2",
                params![id, TransferDirection::Sending.as_str()],
            )?;
            find(tx, &id)
        })
    }

    /// The bytes of a big file start going (or go on after a break: `done` of them are there).
    pub fn transfer_started(&mut self, t: &TransferStart<'_>, now: Millis) -> Result<()> {
        self.write(now, |tx| {
            tx.execute(
                "INSERT INTO file_transfers (file_id, direction, version, sha256, total_bytes,
                   done_bytes, started_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, min(?6, ?5), ?7)
                 ON CONFLICT (file_id) DO UPDATE SET direction = ?2, version = ?3, sha256 = ?4,
                   total_bytes = ?5, done_bytes = min(?6, ?5),
                   started_at = CASE WHEN file_transfers.sha256 = ?4 THEN file_transfers.started_at
                                     ELSE ?7 END",
                params![
                    t.file,
                    t.direction.as_str(),
                    t.version,
                    t.sha256,
                    t.total,
                    t.done,
                    now.0
                ],
            )?;
            Ok(())
        })
    }

    /// How far a transfer is.
    pub fn transfer_progress(&mut self, file: &str, done: i64) -> Result<()> {
        self.write(Millis::ZERO, |tx| {
            tx.execute(
                "UPDATE file_transfers SET done_bytes = min(?2, total_bytes) WHERE file_id = ?1",
                params![file, done],
            )?;
            Ok(())
        })
    }

    /// A transfer is over, whichever way it ended.
    pub fn transfer_ended(&mut self, file: &str) -> Result<()> {
        self.write(Millis::ZERO, |tx| {
            tx.execute("DELETE FROM file_transfers WHERE file_id = ?1", [file])?;
            Ok(())
        })
    }

    /// Every transfer now, oldest first.
    pub fn transfers(&mut self) -> Result<Vec<TransferRow>> {
        self.read(Millis::ZERO, |tx| {
            let mut stmt = tx.prepare_cached(
                "SELECT t.file_id, f.project_id, f.path, t.direction, t.version, t.sha256,
                   t.done_bytes, t.total_bytes, t.started_at
                 FROM file_transfers t JOIN project_files f ON f.id = t.file_id
                 ORDER BY t.started_at, t.file_id",
            )?;
            let mut rows = stmt.query([])?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                out.push(TransferRow {
                    file_id: r.get(0)?,
                    project_id: r.get(1)?,
                    path: r.get(2)?,
                    direction: crate::error::word(&r.get::<_, String>(3)?)?,
                    version: r.get(4)?,
                    sha256: r.get(5)?,
                    done_bytes: r.get(6)?,
                    total_bytes: r.get(7)?,
                    started_at: Millis(r.get(8)?),
                });
            }
            Ok(out)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{T0, repo, store};
    use crate::{DiskChange, HeadSeen};
    use api::project_media::{FileFacts, StoredView};
    use rules::project_file::{FileSync, MAX_FILE_BYTES, SyncMove};
    use rules::project_media::{FileKind, PreviewState};
    use rules::project_presence::{FETCH_UP_TO_DEFAULT, UNSENT_NOT_FREED};

    const MIB: i64 = 1_048_576;

    fn team_project(s: &mut Store) -> String {
        let r = repo(s);
        let p = s
            .ensure_project(&r.id, &|_: &str| false, "proj-1", T0)
            .unwrap();
        s.conn()
            .execute(
                "UPDATE projects SET home = 'team', team_id = 'team-1' WHERE id = ?1",
                [&p.id],
            )
            .unwrap();
        s.set_project_bucket(&p.id, true).unwrap();
        p.id
    }

    /// A teammate's version in the bucket, as the changes feed says it.
    fn big_view(id: &str, path: &str, version: i64, size: i64, sha: &str) -> ProjectFileView {
        let json = api::examples::all()
            .into_iter()
            .find(|e| e.name == "project_file.live")
            .expect("an example file")
            .json;
        let inner = json
            .as_object()
            .and_then(|o| o.values().find(|v| v.get("path").is_some()))
            .cloned()
            .unwrap_or(json);
        let mut v: ProjectFileView = serde_json::from_value(inner).unwrap();
        v.id = api::common::ProjectFileId::new(id);
        v.path = path.into();
        v.version = version;
        v.sha256 = Some(sha.into());
        v.size = Some(size);
        v.stored = Some(StoredView {
            place: place_for(size as u64).into(),
            kind: Some(FileKind::Video.into()),
            media_type: Some("video/mp4".into()),
            facts: Some(FileFacts {
                width: Some(1920),
                height: Some(1080),
                duration_ms: None,
                pages: None,
            }),
            preview: Some(PreviewState::None.into()),
        });
        v
    }

    fn stat(sha: &str, size: i64) -> DiskStat {
        DiskStat {
            sha256: Some(sha.into()),
            size,
            mtime_ns: 7,
            executable: false,
        }
    }

    /// A big file removed here while a teammate saved a newer version: its delete is dropped, and the
    /// file is one that this machine never had.
    /// A big file of the team's that never was here, and somebody saves another text at its path: they
    /// didn't see the team's, so the write goes on nothing. One that was here once and was freed, or
    /// that is named by who writes, is written over as any file.
    #[test]
    fn a_save_found_where_a_big_file_never_was_goes_on_nothing() {
        for (found, freed, sha, base) in [
            (true, false, "mine", 0),
            (true, true, "mine", 1),
            (true, false, "s1", 1),
            (false, false, "mine", 1),
        ] {
            let mut s = store();
            let p = team_project(&mut s);
            let v = big_view("f", "a.mp4", 1, 30 * MIB, "s1");
            s.record_head(&p, &v, false).unwrap();
            if freed {
                s.get_asked("f").unwrap();
                s.arrived("f", 1, &stat("s1", 30 * MIB), None, T0).unwrap();
                s.free_asked("f").unwrap();
                s.freed("f", T0).unwrap();
            }
            assert_eq!(s.file("f").unwrap().presence, Some(Presence::NotHere));
            let change = DiskChange {
                project: p.clone(),
                path: "a.mp4".into(),
                new_id: "f-new".into(),
                content: Some(stat(sha, 3)),
                seen: None,
                made_by: VersionSource::Folder,
                session: None,
            };
            let r = match found {
                true => s.record_found(&change, T0),
                false => s.record_change(&change, T0),
            }
            .unwrap();
            let why = format!("{found} {freed} {sha}");
            assert_eq!((r.id.as_str(), r.base_version), ("f", base), "{why}");
            assert_eq!((r.presence, r.on_disk), (Some(Presence::Here), true));
            let write = s.claim_write("f", "w-1").unwrap();
            assert_eq!(write.map(|w| w.base_version), Some(base), "{why}");
        }
    }

    #[test]
    fn a_big_file_whose_delete_the_team_dropped_is_not_here() {
        for (size, there) in [(2, Presence::Coming), (100, Presence::NotHere)] {
            let mut s = store();
            let p = team_project(&mut s);
            s.record_head(&p, &big_view("f", "a.mp4", 1, 2 * MIB, "aa"), false)
                .unwrap();
            s.arrived("f", 1, &stat("aa", 2 * MIB), None, T0).unwrap();
            let removed = DiskChange {
                project: p.clone(),
                path: "a.mp4".into(),
                new_id: "other".into(),
                content: None,
                seen: Some("aa".into()),
                made_by: VersionSource::Folder,
                session: None,
            };
            s.record_change(&removed, T0).unwrap();
            s.claim_write("f", "w-1").unwrap().unwrap();
            let newer = big_view("f", "a.mp4", 2, size * MIB, "bb");
            let dropped = SyncMove::DeleteDropped {
                disk_is_what_was_sent: true,
            };
            let answer = crate::project_files::tests::stale_without_copy(&newer);
            let r = s.settle_write("w-1", dropped, &answer).unwrap();
            assert_eq!((r.presence, r.on_disk), (Some(there), false));
            assert_eq!((r.base_version, r.head_version), (2, 2));
            assert_eq!(r.sync, FileSync::Synced);
        }
    }

    /// The team cleared a big file that nobody deleted, because its person was out of the team. The
    /// one here stays. It isn't freed: that leaves the bytes to the team, which has none.
    #[test]
    fn a_big_file_that_the_team_cleared_stays_and_is_not_freed() {
        let mut s = store();
        let p = team_project(&mut s);
        let mut v = big_view("f", "personal/a.mp4", 1, 2 * MIB, "aa");
        s.record_head(&p, &v, false).unwrap();
        s.arrived("f", 1, &stat("aa", 2 * MIB), None, T0).unwrap();
        v.status = FileStatus::Gone.into();
        for _ in 0..2 {
            s.record_head(&p, &v, false).unwrap();
            let r = s.file("f").unwrap();
            assert_eq!((r.on_disk, r.presence), (true, None));
            assert_eq!((r.sync, r.head_deleted), (FileSync::Synced, false));
        }
        assert!(s.free_asked("f").is_err());
    }

    #[test]
    fn a_teammates_big_file_is_here_by_itself_only_up_to_the_setting_and_never_in_a_sandbox() {
        let mut s = store();
        let p = team_project(&mut s);
        assert_eq!(s.files_settings().unwrap().fetch_up_to, FETCH_UP_TO_DEFAULT);
        let small = big_view("f-small", "a.mp4", 1, 2 * MIB, "aa");
        let large = big_view("f-large", "b.mp4", 1, 100 * MIB, "bb");
        assert!(matches!(
            s.record_head(&p, &small, false).unwrap(),
            HeadSeen::Current(_)
        ));
        s.record_head(&p, &large, false).unwrap();
        let sandboxed = big_view("f-cloud", "c.mp4", 1, 2 * MIB, "cc");
        s.record_head(&p, &sandboxed, true).unwrap();
        let row = |s: &mut Store, id: &str| s.file(id).unwrap();
        let a = row(&mut s, "f-small");
        assert_eq!(a.presence, Some(Presence::Coming));
        assert_eq!(row(&mut s, "f-large").presence, Some(Presence::NotHere));
        assert_eq!(row(&mut s, "f-cloud").presence, Some(Presence::NotHere));
        // Not on disk, up to date with the team, and what it is is kept.
        assert!(!a.on_disk && a.sync == FileSync::Synced);
        assert_eq!((a.base_version, a.base_sha256.as_deref()), (1, Some("aa")));
        assert_eq!(a.head_place, Some(Place::Bucket));
        assert_eq!(a.head_kind, Some(FileKind::Video));
        assert_eq!(a.head_size, Some(2 * MIB));
        assert_eq!(a.head_facts.and_then(|f| f.width), Some(1920));
        // Not "incoming": nothing is coming that wasn't asked for.
        assert_ne!(
            row(&mut s, "f-large").word,
            rules::project_file::FileWord::Incoming
        );
        // A newer version of a file not here stays not here, and is its new base.
        s.record_head(&p, &big_view("f-large", "b.mp4", 2, 101 * MIB, "b2"), false)
            .unwrap();
        let b = row(&mut s, "f-large");
        assert_eq!(b.presence, Some(Presence::NotHere));
        assert_eq!((b.base_version, b.base_sha256.as_deref()), (2, Some("b2")));
        // A higher setting applies to files seen from now on.
        let set = s.files_settings().unwrap();
        let changed = s.change_files_settings(set.version, 200 * MIB).unwrap();
        assert_eq!(changed.version, set.version + 1);
        assert_eq!(
            s.change_files_settings(set.version, 300 * MIB)
                .unwrap_err()
                .to_string(),
            crate::StoreError::Refused(Refusal::with_message(
                Code::Stale,
                "These settings changed meanwhile. Read them again."
            ))
            .to_string()
        );
        assert!(s.change_files_settings(changed.version, MIB - 1).is_err());
        s.record_head(&p, &big_view("f-new", "d.mp4", 1, 150 * MIB, "dd"), false)
            .unwrap();
        assert_eq!(row(&mut s, "f-new").presence, Some(Presence::Coming));
    }

    #[test]
    fn get_cancel_arrive_and_free_move_by_the_rule() {
        let mut s = store();
        let p = team_project(&mut s);
        s.record_head(&p, &big_view("f", "v.mp4", 3, 100 * MIB, "cc"), false)
            .unwrap();
        assert_eq!(s.file("f").unwrap().presence, Some(Presence::NotHere));
        assert_eq!(s.get_asked("f").unwrap().presence, Some(Presence::Coming));
        assert_eq!(s.cancel_get("f").unwrap().presence, Some(Presence::NotHere));
        s.get_asked("f").unwrap();
        // An arrival of another version than the row waits for changes nothing.
        assert!(s.arrived("f", 2, &stat("cc", 100 * MIB), None, T0).is_err());
        let here = s.arrived("f", 3, &stat("cc", 100 * MIB), None, T0).unwrap();
        assert_eq!(here.presence, Some(Presence::Here));
        assert!(here.on_disk && here.sync == FileSync::Synced);
        assert_eq!(here.disk_sha256.as_deref(), Some("cc"));
        assert_eq!(s.versions("f").unwrap().len(), 1);
        // Free: going, then not here, with the team's newest as its base.
        assert_eq!(s.free_asked("f").unwrap().presence, Some(Presence::Going));
        let freed = s.freed("f", T0).unwrap();
        assert_eq!(freed.presence, Some(Presence::NotHere));
        assert!(!freed.on_disk && freed.sync == FileSync::Synced);
        assert_eq!(freed.base_version, 3);
        // Nothing to send for it.
        assert_eq!(s.claim_write("f", "w-1").unwrap(), None);
    }

    #[test]
    fn a_big_file_whose_newest_moves_to_the_database_has_no_presence() {
        let mut s = store();
        let p = team_project(&mut s);
        // One here, one not here.
        s.record_head(&p, &big_view("f", "v.mp4", 1, 2 * MIB, "aa"), false)
            .unwrap();
        s.arrived("f", 1, &stat("aa", 2 * MIB), None, T0).unwrap();
        s.record_head(&p, &big_view("g", "w.mp4", 1, 100 * MIB, "bb"), false)
            .unwrap();
        assert_eq!(s.file("g").unwrap().presence, Some(Presence::NotHere));
        // A teammate saves small versions of both.
        s.record_head(&p, &big_view("f", "v.mp4", 2, 10, "a2"), false)
            .unwrap();
        s.record_head(&p, &big_view("g", "w.mp4", 2, 10, "b2"), false)
            .unwrap();
        let f = s.file("f").unwrap();
        assert_eq!((f.presence, f.head_place), (None, Some(Place::Database)));
        assert!(f.on_disk && f.head_version > f.base_version);
        // The one not here is a file this machine never had: fetched as any.
        let g = s.file("g").unwrap();
        assert_eq!((g.presence, g.base_version, g.on_disk), (None, 0, false));
    }

    #[test]
    fn a_file_with_unsent_changes_is_never_freed() {
        let mut s = store();
        let p = team_project(&mut s);
        s.record_head(&p, &big_view("f", "v.mp4", 1, 2 * MIB, "aa"), false)
            .unwrap();
        s.arrived("f", 1, &stat("aa", 2 * MIB), None, T0).unwrap();
        s.record_change(
            &DiskChange {
                project: p.clone(),
                path: "v.mp4".into(),
                new_id: "unused".into(),
                content: Some(stat("a2", 3 * MIB)),
                seen: Some("aa".into()),
                made_by: VersionSource::Folder,
                session: None,
            },
            T0,
        )
        .unwrap();
        let err = s.free_asked("f").unwrap_err();
        assert!(err.to_string().contains(UNSENT_NOT_FREED), "{err}");
        assert_eq!(s.file("f").unwrap().presence, Some(Presence::Here));
        // It is sent as an upload: its size goes with the write.
        let w = s.claim_write("f", "w-1").unwrap().unwrap();
        assert_eq!(w.size, Some(3 * MIB));
        assert_eq!(w.sha256.as_deref(), Some("a2"));
        // The upload is given up (the file changed again): the write goes, the file waits.
        let row = s.drop_write("w-1").unwrap().unwrap();
        assert_eq!((row.write_id, row.sync), (None, FileSync::Pending));
    }

    #[test]
    fn a_big_conflict_moves_the_file_to_its_copy_and_leaves_the_teams_newest_away() {
        use api::error::{Current, ErrorBody};
        use api::project::ProjectFileNow;
        let mut s = store();
        let p = team_project(&mut s);
        s.record_head(&p, &big_view("f", "v.mp4", 1, 2 * MIB, "aa"), false)
            .unwrap();
        s.arrived("f", 1, &stat("aa", 2 * MIB), None, T0).unwrap();
        let edit = |s: &mut Store, sha: &str, seen: &str| {
            s.record_change(
                &DiskChange {
                    project: p.clone(),
                    path: "v.mp4".into(),
                    new_id: "unused".into(),
                    content: Some(stat(sha, 3 * MIB)),
                    seen: Some(seen.into()),
                    made_by: VersionSource::Folder,
                    session: None,
                },
                T0,
            )
            .unwrap();
        };
        edit(&mut s, "a2", "aa");
        s.claim_write("f", "w-1").unwrap().unwrap();
        let head = big_view("f", "v.mp4", 2, 100 * MIB, "bb");
        let copy = big_view("f-copy", "v (conflict).mp4", 1, 3 * MIB, "a2");
        let body = ErrorBody::from_refusal(
            &Refusal::new(Code::Stale),
            Some(Current::ProjectFile(Box::new(ProjectFileNow {
                file: head.clone(),
                conflict_copy: Some(copy.clone()),
            }))),
        );
        s.settle_write(
            "w-1",
            SyncMove::Stale,
            &crate::WriteAnswer::Refused(body.clone()),
        )
        .unwrap();
        let big = crate::BigPlaced {
            copy_moved_ns: Some(9),
            original_away: true,
            sandbox: false,
        };
        let r = s.big_conflict_placed("f", &copy, true, big).unwrap();
        // The original is the team's newest, in the bucket and not on disk: nothing to send,
        // never read as a delete.
        assert_eq!((r.sync, r.on_disk), (FileSync::Synced, false));
        assert_eq!((r.base_version, r.presence), (2, Some(Presence::NotHere)));
        assert_eq!(r.write_id, None);
        // The copy is the file moved to its path.
        let c = s.file("f-copy").unwrap();
        assert_eq!((c.on_disk, c.disk_sha256.as_deref()), (true, Some("a2")));
        assert_eq!(
            (c.disk_mtime_ns, c.presence),
            (Some(9), Some(Presence::Here))
        );
        assert_eq!(c.sync, FileSync::Synced);
    }

    #[test]
    fn a_big_conflicts_copy_of_a_file_edited_again_is_not_here() {
        use api::error::{Current, ErrorBody};
        use api::project::ProjectFileNow;
        let mut s = store();
        let p = team_project(&mut s);
        s.record_head(&p, &big_view("f", "v.mp4", 1, 2 * MIB, "aa"), false)
            .unwrap();
        s.arrived("f", 1, &stat("aa", 2 * MIB), None, T0).unwrap();
        s.record_change(
            &DiskChange {
                project: p.clone(),
                path: "v.mp4".into(),
                new_id: "unused".into(),
                content: Some(stat("a2", 3 * MIB)),
                seen: Some("aa".into()),
                made_by: VersionSource::Folder,
                session: None,
            },
            T0,
        )
        .unwrap();
        s.claim_write("f", "w-1").unwrap().unwrap();
        let copy = big_view("f-copy", "v (conflict).mp4", 1, 3 * MIB, "a2");
        let body = ErrorBody::from_refusal(
            &Refusal::new(Code::Stale),
            Some(Current::ProjectFile(Box::new(ProjectFileNow {
                file: big_view("f", "v.mp4", 2, 100 * MIB, "bb"),
                conflict_copy: Some(copy.clone()),
            }))),
        );
        s.settle_write("w-1", SyncMove::Stale, &crate::WriteAnswer::Refused(body))
            .unwrap();
        let big = crate::BigPlaced {
            copy_moved_ns: None,
            original_away: false,
            sandbox: false,
        };
        let r = s.big_conflict_placed("f", &copy, false, big).unwrap();
        // The person's newest edit stays, to be sent on the team's newest.
        assert!(r.on_disk);
        let c = s.file("f-copy").unwrap();
        assert_eq!((c.on_disk, c.presence), (false, Some(Presence::NotHere)));
        assert_eq!((c.sync, c.base_version), (FileSync::Synced, 1));
    }

    #[test]
    fn a_file_put_where_a_big_file_is_not_here_is_here_and_sent_on_the_teams_newest() {
        let mut s = store();
        let p = team_project(&mut s);
        s.record_head(&p, &big_view("f", "v.mp4", 4, 100 * MIB, "aa"), false)
            .unwrap();
        let r = s
            .record_change(
                &DiskChange {
                    project: p.clone(),
                    path: "v.mp4".into(),
                    new_id: "unused".into(),
                    content: Some(stat("bb", 2 * MIB)),
                    seen: None,
                    made_by: VersionSource::Folder,
                    session: None,
                },
                T0,
            )
            .unwrap();
        assert_eq!(r.id, "f");
        assert_eq!(r.presence, Some(Presence::Here));
        let w = s.claim_write("f", "w-1").unwrap().unwrap();
        assert_eq!(w.base_version, 4);
    }

    #[test]
    fn without_a_bucket_a_big_file_stays_here_and_over_the_top_it_always_does() {
        let mut s = store();
        let p = team_project(&mut s);
        s.set_project_bucket(&p, false).unwrap();
        let put = |s: &mut Store, path: &str, size: i64| {
            s.record_change(
                &DiskChange {
                    project: p.clone(),
                    path: path.into(),
                    new_id: format!("f-{path}"),
                    content: Some(stat(&format!("{size:064x}"), size)),
                    seen: None,
                    made_by: VersionSource::Folder,
                    session: None,
                },
                T0,
            )
            .unwrap()
        };
        let big = put(&mut s, "big.bin", MAX_FILE_BYTES as i64 + 1);
        assert_eq!(big.held, Some(HeldBack::TooLarge));
        // Its bytes were read: once the server keeps big files, it is sent.
        s.set_project_bucket(&p, true).unwrap();
        assert_eq!(s.file(&big.id).unwrap().sync, FileSync::Pending);
        let top = put(&mut s, "huge.bin", rules::project_file::TOP_FILE_BYTES + 1);
        assert_eq!(top.held, Some(HeldBack::OverTop));
        assert_eq!(top.disk_sha256, None);
    }

    #[test]
    fn transfers_are_listed_and_end() {
        let mut s = store();
        let p = team_project(&mut s);
        s.record_head(&p, &big_view("f", "v.mp4", 1, 100 * MIB, "aa"), false)
            .unwrap();
        s.get_asked("f").unwrap();
        s.transfer_started(
            &TransferStart {
                file: "f",
                direction: TransferDirection::Getting,
                version: 1,
                sha256: "aa",
                total: 100 * MIB,
                done: 0,
            },
            T0,
        )
        .unwrap();
        s.transfer_progress("f", 10 * MIB).unwrap();
        let t = s.transfers().unwrap();
        assert_eq!(t.len(), 1);
        assert_eq!((t[0].done_bytes, t[0].path.as_str()), (10 * MIB, "v.mp4"));
        s.cancel_get("f").unwrap();
        assert!(s.transfers().unwrap().is_empty());
    }
}
