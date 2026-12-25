//! Project files on this machine (plan 07, 3.6 and 3.7): what is on disk, what it is based on,
//! what the team has, and the one write in flight.
//!
//! A file's row is its own outbox entry: `sync = 'pending'` waits, `write_id` makes a resend
//! safe, `answer` keeps the server's refusal or its 409. Every move is decided by
//! `rules::project_file::file_sync_step`, with the old state in the `WHERE`. The bytes of every
//! content are in the blob folder, kept by the core; this module only names them by SHA-256.

use crate::error::word;
use crate::{Result, Store, StoreError};
use api::error::{Current, ErrorBody};
use api::project::{ProjectFileVersions, ProjectFileView};
use api::project_media::FileFacts;
use rules::project_file::{
    FileStatus, FileSync, FileWord, HeldBack, MAX_FILE_BYTES, SyncMove, VersionKind, VersionSource,
    Visibility, among_newest, check_path, file_sync_step, is_conflict_path, path_key,
    push_refusal_settles, visibility, within_keep,
};
use rules::project_file::{Place, TOP_FILE_BYTES};
use rules::project_media::{FileKind, PreviewState};
use rules::project_presence::{FetchFailure, Presence, PresenceMove, presence_step};
use rules::{ClosedList, Code, Millis, Refusal};
use rusqlite::{OptionalExtension, Row, Transaction, params};
use std::collections::HashSet;

/// A file of a project on this machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileRow {
    pub id: String,
    pub project_id: String,
    pub path: String,
    pub path_key: String,
    pub personal: bool,
    /// The last scan found it on disk.
    pub on_disk: bool,
    /// `None` when gone, or when it is over 1 MiB and was never read.
    pub disk_sha256: Option<String>,
    pub disk_size: Option<i64>,
    pub disk_mtime_ns: Option<i64>,
    pub executable: bool,
    /// The server version the disk's content is based on. 0: none.
    pub base_version: i64,
    pub base_sha256: Option<String>,
    /// The base version is a delete: the file is clean while gone.
    pub base_deleted: bool,
    /// The newest server version this machine knows of, and whether it is a delete.
    pub head_version: i64,
    pub head_deleted: bool,
    /// That version's SHA-256; `None` for a delete or no version.
    pub head_sha256: Option<String>,
    pub sync: FileSync,
    pub held: Option<HeldBack>,
    /// The server's refusal, or its 409 with the conflict copy, as JSON.
    pub answer: Option<String>,
    pub write_id: Option<String>,
    pub write_sha256: Option<String>,
    pub write_base: Option<i64>,
    pub write_executable: Option<bool>,
    /// For a conflict copy: the file it was meant for.
    pub conflict_of: Option<String>,
    pub plan_of_session: Option<String>,
    /// The work item this saved plan names (`rules::project_file::plan_item_of`), read from the
    /// content `plan_item_sha256`; it counts only while that is the content on disk.
    pub plan_item: Option<String>,
    pub plan_item_sha256: Option<String>,
    pub changed_at: Millis,
    /// The word a screen shows, from the view (`rules::project_file::file_word`).
    pub word: FileWord,
    /// For a file whose newest version is in the bucket: whether it is in the folder. `None`
    /// for a file in the database, always here.
    pub presence: Option<Presence>,
    /// What the team's newest version is, as the server said (`api::project_media::StoredView`).
    pub head_size: Option<i64>,
    pub head_place: Option<Place>,
    pub head_kind: Option<FileKind>,
    pub head_media_type: Option<String>,
    pub head_facts: Option<FileFacts>,
    pub head_preview: Option<PreviewState>,
    /// The size a claimed write of a big file sends.
    pub write_size: Option<i64>,
    /// The fetch of version `fetch_failed_version` failed for good, and why: it isn't fetched
    /// by itself again (`rules::project_presence::fetches_again_by_itself`).
    pub fetch_failed: Option<FetchFailure>,
    pub fetch_failed_version: Option<i64>,
}

impl FileRow {
    /// Whether the file's bytes are in the folder: a file in the database always is when on
    /// disk; a big one when its presence says so.
    pub fn here(&self) -> bool {
        self.on_disk && !self.away()
    }

    /// Whether the file is a big one of the team's that is not in the folder, and wasn't deleted.
    pub(crate) fn away(&self) -> bool {
        matches!(self.presence, Some(Presence::NotHere | Presence::Coming))
    }

    /// Whether the file in the folder has changes not sent to the team (or never sent).
    pub fn unsent(&self) -> bool {
        self.write_id.is_some()
            || !matches!(self.sync, FileSync::Synced)
                && !(self.sync == FileSync::HeldBack && self.held == Some(HeldBack::ReadOnly))
    }

    /// The version of the team's file `its` that this row of it is based on, by its content. 0: none,
    /// so what the row knows is of another file. A rondun before 0.2.21 could send a file under an id
    /// of its own with the number of the deleted one at its path: the team made a new file of it,
    /// whose first version says that it was written on a later one. The team's file can also be gone.
    ///
    /// A text that is up to date with that other file is older than all that the team has. So it is
    /// based on the version before the team's newest: it stays until that one takes its place, as any
    /// older text does, and a delete of it is never one of the team's newest. The first version has
    /// none before it: 0, and [`Store::count_again`] says what becomes of the text.
    ///
    /// A row that says only that the file is gone here, or isn't here yet, has no text to lose: when the
    /// team has none of what it knows, it is based on nothing, and the team's file comes.
    ///
    /// `None`: nothing says it. The team's server can have been put back to an earlier copy, and the
    /// text here be the only one. A conflict copy's first version says the one that its writer had
    /// seen, also once a person kept the copy as a file of its own: its path tells
    /// ([`is_conflict_path`]).
    pub fn based_on(&self, its: &ProjectFileVersions) -> Option<i64> {
        if self.base_version == 0 {
            return Some(0);
        }
        let same = its.versions.iter().filter(|v| v.sha256 == self.base_sha256);
        if let Some(version) = same.map(|v| v.version).max() {
            return Some(version);
        }
        if is_idle(self) {
            return Some(0);
        }
        let first = its.versions.iter().find(|v| v.version == 1);
        let was_a_copy = its.file.conflict_of.is_some() || is_conflict_path(&its.file.path);
        let made_anew = !was_a_copy && first.is_some_and(|v| v.base_version > 0);
        let gone = its.file.status.known() == Some(FileStatus::Gone);
        let up_to_date = self.on_disk && self.sync == FileSync::Synced;
        let older = if up_to_date { its.file.version - 1 } else { 0 };
        (made_anew || gone).then_some(older)
    }
}

/// What a scan or a tool found on disk for one file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiskStat {
    /// Lower-case hex. `None` for a file over 1 MiB, whose bytes are never read.
    pub sha256: Option<String>,
    pub size: i64,
    pub mtime_ns: i64,
    pub executable: bool,
}

/// New content of a file, or that it is gone, found by the scan, written by a tool or saved
/// as a session's plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiskChange {
    pub project: String,
    pub path: String,
    /// The id for a file this machine has no row for yet.
    pub new_id: String,
    /// `None`: the file is gone.
    pub content: Option<DiskStat>,
    /// The SHA-256 the caller saw on disk before (`None`: no file, or one never read). Another
    /// value in the row means two writers: `stale`.
    pub seen: Option<String>,
    pub made_by: VersionSource,
    pub session: Option<String>,
}

/// A write to send: exactly what was claimed, sent again until the server answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingWrite {
    pub file_id: String,
    pub project_id: String,
    pub path: String,
    pub write_id: String,
    /// `None`: a delete.
    pub sha256: Option<String>,
    pub base_version: i64,
    pub executable: bool,
    /// For a big file: its size. The write is then an upload, whose id is `write_id`.
    pub size: Option<i64>,
}

/// The server's answer to a write.
#[derive(Clone, Debug, PartialEq)]
pub enum WriteAnswer {
    /// Stored, unchanged, or the same write again: the file as the server has it now.
    Stored(ProjectFileView),
    /// The same, of a write that made the file: the team had none with its id before.
    Created(ProjectFileView),
    /// A refusal: `stale` with a conflict copy, or one that settles the write.
    Refused(ErrorBody),
}

/// What a change the team made means for this machine's file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HeadSeen {
    /// Nothing to do: this machine has that version, or a newer one.
    Current(FileRow),
    /// The file here is clean and older: fetch the head and put it in place, then
    /// [`Store::pulled`].
    Fetch(FileRow),
    /// The file here is clean and the head is a delete: remove it, then [`Store::pulled`] with
    /// no content.
    Remove(FileRow),
    /// The file changed here too: its write goes on its old base, and the server keeps both.
    Later(FileRow),
    /// Another file here, never sent, has this path. The team's file is not recorded: move
    /// the local one aside ([`Store::move_aside`]), or take the team's id for it
    /// ([`Store::reissue_file`]), then see the change again.
    PathTaken(FileRow),
    /// The file here at this path is one the team deleted, and it is still to be removed, or a write
    /// of it is on its way. The team's file is another one, not recorded: see the change again once
    /// the path is free.
    PathLeaves(FileRow),
    /// The team deleted this file, and the one here at its path has an older version of the team's
    /// and another id. Not recorded. Ask the team for the file of that id: when it has one, that is
    /// the one here, and this change says nothing about it. When it has none, the file here is this
    /// one: [`Store::record_head_of`].
    MaybeThis(FileRow),
    /// The team is at an earlier version of this file than this machine, or has another content as
    /// the same one: the row has versions of another file, or this answer is from before. Not
    /// recorded. Ask the team for the file's versions, then [`Store::count_again`].
    Earlier(FileRow),
    /// The team's file has a path `rules::project_file::check_path` refuses (a server with
    /// older rules, or one that isn't ours): it is not recorded, and never written here.
    BadPath,
}

/// One content in this machine's history of a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VersionRow {
    pub n: i64,
    pub kind: VersionKind,
    pub sha256: Option<String>,
    pub size: Option<i64>,
    pub executable: bool,
    pub at: Millis,
    pub made_by: VersionSource,
    pub session_id: Option<String>,
    pub server_version: Option<i64>,
}

const COLUMNS: &str = "f.id, f.project_id, f.path, f.path_key, f.personal, f.disk, f.disk_sha256, f.disk_size, f.disk_mtime_ns, f.executable, f.base_version, f.base_sha256, f.head_version, f.head_deleted, f.head_sha256, f.sync, f.held, f.answer, f.write_id, f.write_sha256, f.write_base, f.write_executable, f.conflict_of, f.plan_of_session, f.changed_at, f.base_deleted, w.word, f.plan_item, f.plan_item_sha256, f.presence, f.head_size, f.head_place, f.head_kind, f.head_media_type, f.head_facts, f.head_preview, f.write_size, f.fetch_failed, f.fetch_failed_version";

const FROM: &str = "project_files f JOIN temp.project_file_words w ON w.id = f.id";

/// When a file last changed on this machine: the time of its newest version.
const NEWEST: &str = "(SELECT max(v.at) FROM project_file_versions v WHERE v.file_id = f.id)";

/// A `LIKE` pattern for the lower-case paths that start with `prefix`.
fn like_prefix(prefix: &str) -> String {
    let mut out = String::with_capacity(prefix.len() + 1);
    for c in prefix.to_lowercase().chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('%');
    out
}

fn from_row(r: &Row<'_>) -> Result<FileRow> {
    Ok(FileRow {
        id: r.get(0)?,
        project_id: r.get(1)?,
        path: r.get(2)?,
        path_key: r.get(3)?,
        personal: r.get::<_, i64>(4)? == 1,
        on_disk: r.get::<_, String>(5)? == "present",
        disk_sha256: r.get(6)?,
        disk_size: r.get(7)?,
        disk_mtime_ns: r.get(8)?,
        executable: r.get::<_, i64>(9)? == 1,
        base_version: r.get(10)?,
        base_sha256: r.get(11)?,
        head_version: r.get(12)?,
        head_deleted: r.get::<_, i64>(13)? == 1,
        head_sha256: r.get(14)?,
        sync: word(&r.get::<_, String>(15)?)?,
        held: r
            .get::<_, Option<String>>(16)?
            .map(|w| word(&w))
            .transpose()?,
        answer: r.get(17)?,
        write_id: r.get(18)?,
        write_sha256: r.get(19)?,
        write_base: r.get(20)?,
        write_executable: r.get::<_, Option<i64>>(21)?.map(|x| x == 1),
        conflict_of: r.get(22)?,
        plan_of_session: r.get(23)?,
        changed_at: Millis(r.get(24)?),
        base_deleted: r.get::<_, i64>(25)? == 1,
        word: word(&r.get::<_, String>(26)?)?,
        plan_item: r.get(27)?,
        plan_item_sha256: r.get(28)?,
        presence: opt_word(r.get(29)?)?,
        head_size: r.get(30)?,
        head_place: opt_word(r.get(31)?)?,
        head_kind: opt_word(r.get(32)?)?,
        head_media_type: r.get(33)?,
        head_facts: r
            .get::<_, Option<String>>(34)?
            .map(|j| serde_json::from_str(&j))
            .transpose()?,
        head_preview: opt_word(r.get(35)?)?,
        write_size: r.get(36)?,
        fetch_failed: opt_word(r.get(37)?)?,
        fetch_failed_version: r.get(38)?,
    })
}

fn opt_word<T: ClosedList + std::str::FromStr<Err = rules::UnknownWord>>(
    w: Option<String>,
) -> Result<Option<T>> {
    w.map(|w| word(&w)).transpose()
}

fn query(tx: &Transaction<'_>, filter: &str, args: impl rusqlite::Params) -> Result<Vec<FileRow>> {
    let mut stmt = tx.prepare_cached(&format!("SELECT {COLUMNS} FROM {FROM} WHERE {filter}"))?;
    let mut rows = stmt.query(args)?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        out.push(from_row(r)?);
    }
    Ok(out)
}

pub(crate) fn find(tx: &Transaction<'_>, id: &str) -> Result<Option<FileRow>> {
    Ok(query(tx, "f.id = ?1", [id])?.into_iter().next())
}

pub(crate) fn get(tx: &Transaction<'_>, id: &str) -> Result<FileRow> {
    find(tx, id)?.ok_or_else(|| Refusal::new(Code::NotFound).into())
}

/// The row of a path: the one with exactly this path (on disk first, then the one that the team
/// has there), else the one on disk whose path differs only by letter case.
fn at_path(tx: &Transaction<'_>, project: &str, path: &str) -> Result<Option<FileRow>> {
    let exact = query(
        tx,
        "f.project_id = ?1 AND f.path = ?2
           ORDER BY f.disk = 'present' DESC, (f.head_version > 0 AND f.head_deleted = 0) DESC,
             f.changed_at DESC",
        params![project, path],
    )?;
    if let Some(r) = exact.into_iter().next() {
        return Ok(Some(r));
    }
    Ok(query(
        tx,
        "f.project_id = ?1 AND f.path_key = ?2 AND f.disk = 'present'
           AND (f.held IS NULL OR f.held <> 'bad_name')",
        params![project, path_key(path)],
    )?
    .into_iter()
    .next())
}

/// One row of a file's history.
pub(crate) struct NewVersion<'a> {
    pub kind: VersionKind,
    /// SHA-256, size, executable. `None`: a delete.
    pub content: Option<(&'a str, i64, bool)>,
    pub at: Millis,
    pub made_by: VersionSource,
    pub session: Option<&'a str>,
    pub server_version: Option<i64>,
}

pub(crate) fn add_version(tx: &Transaction<'_>, file: &str, v: NewVersion<'_>) -> Result<()> {
    let NewVersion {
        kind,
        content,
        at,
        made_by,
        session,
        server_version,
    } = v;
    tx.execute(
        "INSERT INTO project_file_versions (file_id, n, kind, sha256, size, executable, at, made_by,
           session_id, server_version)
         VALUES (?1, (SELECT coalesce(max(n), 0) + 1 FROM project_file_versions WHERE file_id = ?1),
                 ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            file,
            kind.as_str(),
            content.map(|c| c.0),
            content.map(|c| c.1),
            i64::from(content.is_some_and(|c| c.2)),
            at.0,
            made_by.as_str(),
            session,
            server_version
        ],
    )?;
    Ok(())
}

pub(crate) fn stale(why: &str) -> StoreError {
    Refusal::with_message(Code::Stale, why).into()
}

/// Moves a row's sync with the rule, `WHERE sync = <from>` plus `guard`. No row changed: the row
/// moved meanwhile, `stale`.
pub(crate) fn move_sync(
    tx: &Transaction<'_>,
    row: &FileRow,
    mv: SyncMove,
    set: &str,
    guard: &str,
    args: &[&dyn rusqlite::ToSql],
) -> Result<FileSync> {
    move_sync_by(tx, row, &[mv], set, guard, args)
}

/// [`move_sync`] by several moves, one after another, in one write.
fn move_sync_by(
    tx: &Transaction<'_>,
    row: &FileRow,
    moves: &[SyncMove],
    set: &str,
    guard: &str,
    args: &[&dyn rusqlite::ToSql],
) -> Result<FileSync> {
    let to = moves
        .iter()
        .try_fold(row.sync, |from, mv| file_sync_step(from, *mv))?;
    let sql = format!(
        "UPDATE project_files SET sync = '{}', {set} WHERE id = ?1 AND sync = '{}' {guard}",
        to.as_str(),
        row.sync.as_str()
    );
    let mut all: Vec<&dyn rusqlite::ToSql> = vec![&row.id];
    all.extend_from_slice(args);
    if tx.execute(&sql, all.as_slice())? == 0 {
        return Err(stale("This file changed meanwhile."));
    }
    Ok(to)
}

/// Whether another file on disk (than `but`) has this name, but for its case. Only one of them can
/// go to the team: the index `project_files_path` lets a second one in only as `bad_name`.
fn name_is_taken(
    tx: &Transaction<'_>,
    project: &str,
    path_key: &str,
    but: Option<&str>,
) -> Result<bool> {
    Ok(tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM project_files WHERE project_id = ?1 AND path_key = ?2
           AND id IS NOT ?3 AND disk = 'present' AND (held IS NULL OR held <> 'bad_name'))",
        params![project, path_key, but],
        |r| r.get(0),
    )?)
}

/// Why new content stays on this machine, decided from its name and size: the core checks
/// secrets itself and calls [`Store::hold`].
fn hold_for(
    tx: &Transaction<'_>,
    row: &FileRow,
    read_only: bool,
    bucket: bool,
) -> Result<Option<HeldBack>> {
    if read_only {
        return Ok(Some(HeldBack::ReadOnly));
    }
    if check_path(&row.path).is_err() {
        return Ok(Some(HeldBack::BadName));
    }
    if row.on_disk && name_is_taken(tx, &row.project_id, &row.path_key, Some(&row.id))? {
        return Ok(Some(HeldBack::BadName));
    }
    if row_waits(tx, row)? || asks_first(tx, row)? {
        return Ok(Some(HeldBack::NotShared));
    }
    if row.on_disk {
        let size = row.disk_size.unwrap_or(0);
        if size > TOP_FILE_BYTES {
            return Ok(Some(HeldBack::OverTop));
        }
        // Never read, or a big file for a server that keeps none: it stays here.
        if row.disk_sha256.is_none() {
            return Ok(Some(unread(size, bucket)));
        }
        if size > MAX_FILE_BYTES as i64 && !bucket {
            return Ok(Some(HeldBack::TooLarge));
        }
    }
    Ok(None)
}

/// Why a file present without a hash stays here: for a server that keeps big files, only a
/// sandbox leaves a big one unread, until asked (`rules::project_presence::sends_by_itself`);
/// else it is too large.
fn unread(size: i64, bucket: bool) -> HeldBack {
    if bucket && size > MAX_FILE_BYTES as i64 && size <= TOP_FILE_BYTES {
        HeldBack::AskToSend
    } else {
        HeldBack::TooLarge
    }
}

/// Whether a hold is about the file's size: it is decided again whenever the content changes,
/// even with a write in flight.
fn size_hold(why: HeldBack) -> bool {
    matches!(
        why,
        HeldBack::TooLarge | HeldBack::OverTop | HeldBack::AskToSend
    )
}

/// Whether the team has this content in `project`, in any file that it can see. What is in a
/// person's own files there, the team doesn't have.
fn team_has(tx: &Transaction<'_>, project: &str, sha256: Option<&str>) -> Result<bool> {
    Ok(tx
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM project_files WHERE project_id = ?1 AND personal = 0
                      AND head_sha256 = ?2)",
        )?
        .query_row(params![project, sha256], |r| r.get(0))?)
}

/// Whether a content of `project` waits for a person's yes ([`HeldBack::NotShared`]), whatever file
/// it is in: the one place that says so. One that was never read (no `sha256`) is known by its
/// size; without a `size`, only by its `sha256`. What the team has needs no yes.
fn content_waits(
    tx: &Transaction<'_>,
    project: &str,
    size: Option<i64>,
    sha256: Option<&str>,
) -> Result<bool> {
    let waits: bool = tx
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM waiting_contents WHERE project_id = ?1
                      AND (sha256 = ?3 AND coalesce(?2, size) = size
                           OR size = ?2 AND (sha256 IS NULL OR ?3 IS NULL)))",
        )?
        .query_row(params![project, size, sha256], |r| r.get(0))?;
    Ok(waits && !team_has(tx, project, sha256)?)
}

/// This content of `project` waits for a person's yes from now on, whatever file it is in. Not one
/// that the team has, and never an empty one, which tells nobody anything: any new file is empty
/// at first (`waiting_contents` takes none).
fn wait_for_a_yes_to(
    tx: &Transaction<'_>,
    project: &str,
    size: i64,
    sha256: Option<&str>,
) -> Result<()> {
    if size > 0 && !team_has(tx, project, sha256)? {
        tx.execute(
            "INSERT OR IGNORE INTO waiting_contents (project_id, size, sha256) VALUES (?1, ?2, ?3)",
            params![project, size, sha256],
        )?;
    }
    Ok(())
}

/// Whether this content is the version of this file that the team server has, on which the next
/// write is based.
fn is_its_base(row: &FileRow, sha256: Option<&str>) -> bool {
    sha256.is_some() && row.base_sha256.as_deref() == sha256
}

/// Whether this file is on disk exactly as in the version it is based on: changed, and put back.
fn is_put_back(tx: &Transaction<'_>, row: &FileRow) -> Result<bool> {
    let sha256 = row.disk_sha256.as_deref();
    Ok(is_its_base(row, sha256)
        && tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM project_file_versions WHERE file_id = ?1
                      AND server_version = ?2 AND sha256 = ?3 AND executable = ?4)",
            params![row.id, row.base_version, sha256, i64::from(row.executable)],
            |r| r.get(0),
        )?)
}

/// [`content_waits`] of what is on disk in this file.
fn row_waits(tx: &Transaction<'_>, row: &FileRow) -> Result<bool> {
    let sha256 = row.disk_sha256.as_deref();
    Ok(row.on_disk
        && !is_its_base(row, sha256)
        && content_waits(tx, &row.project_id, row.disk_size, sha256)?)
}

/// Whether the project of this file asks first ([`rules::project::Sending::AsksFirst`]), and the
/// file is not on disk as the team has it, whatever is in it: a new name, a content that the team
/// has elsewhere, and a delete wait too.
fn asks_first(tx: &Transaction<'_>, row: &FileRow) -> Result<bool> {
    let is_news = if row.on_disk {
        !is_put_back(tx, row)?
    } else {
        row.base_version > 0 && !row.head_deleted
    };
    Ok(is_news && crate::sending::asks_first(&crate::projects::get(tx, &row.project_id)?))
}

/// This file waits for a person's yes, and what is in it does under every name.
fn hold_unshared(tx: &Transaction<'_>, row: &FileRow) -> Result<()> {
    if row.on_disk {
        let (size, sha256) = (row.disk_size.unwrap_or(0), row.disk_sha256.as_deref());
        wait_for_a_yes_to(tx, &row.project_id, size, sha256)?;
    }
    hold_row(tx, row, HeldBack::NotShared)
}

/// `project` asks first from now on: what was saved or deleted in it and is not on its way to the
/// team yet waits. A write that was claimed is finished: the team may have it already.
pub(crate) fn hold_what_is_new(tx: &Transaction<'_>, project: &str) -> Result<()> {
    for row in query(
        tx,
        "f.project_id = ?1 AND f.sync = 'pending' AND f.write_id IS NULL",
        [project],
    )? {
        if asks_first(tx, &row)? {
            hold_unshared(tx, &row)?;
        }
    }
    Ok(())
}

/// Whether what takes the place of this file's content waits for a person's yes as that does:
/// also in a file held back for another reason, or with a write on its way.
fn waits_in_place_of(tx: &Transaction<'_>, row: &FileRow) -> Result<bool> {
    Ok(row.sync != FileSync::Synced
        && (row.held.is_some_and(HeldBack::outlives_a_change) || row_waits(tx, row)?))
}

/// Whether something of `project` waits for a person's yes. In most projects nothing does.
fn something_waits(tx: &Transaction<'_>, project: &str) -> Result<bool> {
    Ok(tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM waiting_contents WHERE project_id = ?1)
             OR EXISTS (SELECT 1 FROM project_files WHERE project_id = ?1
                         AND sync = 'held_back' AND held = 'not_shared')",
        [project],
        |r| r.get(0),
    )?)
}

/// [`Store::wait_along`], inside a write.
fn wait_along(
    tx: &Transaction<'_>,
    project: &str,
    path: &str,
    was: Option<&str>,
    contents: &[(i64, Option<&str>)],
) -> Result<()> {
    let there = at_path(tx, project, path)?;
    let file_waits = match &there {
        Some(row) => waits_in_place_of(tx, row)?,
        None => false,
    };
    if file_waits || (was.is_some() && content_waits(tx, project, None, was)?) {
        for (size, sha256) in contents {
            // The team's version of that file, put back.
            if !there.as_ref().is_some_and(|row| is_its_base(row, *sha256)) {
                wait_for_a_yes_to(tx, project, *size, *sha256)?;
            }
        }
    }
    Ok(())
}

/// What is in `project`, a project of this machine that is the team's from now on, waits for a
/// person's yes ([`HeldBack::NotShared`]): each file on disk, and each content that was saved in it,
/// under whatever name it comes back ([`wait_for_a_yes_to`]). A second file of a name (`bad_name`)
/// waits already, for another name.
pub(crate) fn wait_for_a_yes(tx: &Transaction<'_>, project: &str) -> Result<()> {
    for from in [FileSync::Pending, FileSync::HeldBack] {
        let to = file_sync_step(from, SyncMove::Hold(HeldBack::NotShared))?;
        tx.execute(
            "UPDATE project_files SET sync = ?3, held = ?4
              WHERE project_id = ?1 AND sync = ?2 AND disk = 'present' AND write_id IS NULL
                AND held IS NOT 'bad_name'",
            params![
                project,
                from.as_str(),
                to.as_str(),
                HeldBack::NotShared.as_str()
            ],
        )?;
    }
    tx.execute(
        "INSERT OR IGNORE INTO waiting_contents (project_id, size, sha256)
         SELECT f.project_id, v.size, v.sha256
           FROM project_file_versions v JOIN project_files f ON f.id = v.file_id
          WHERE f.project_id = ?1 AND v.sha256 IS NOT NULL AND v.size > 0
         UNION
         SELECT project_id, disk_size, disk_sha256 FROM project_files
          WHERE project_id = ?1 AND disk = 'present' AND disk_size > 0",
        [project],
    )?;
    Ok(())
}

/// `from` becomes part of `to`: what waits for a yes in either waits in `to`. But a yes is for a
/// content: what is in a file of one of them and doesn't wait there, doesn't in the other.
pub(crate) fn join_waiting(tx: &Transaction<'_>, from: &str, to: &str) -> Result<()> {
    for (waits_in, other) in [(to, from), (from, to)] {
        tx.execute(
            "DELETE FROM waiting_contents WHERE project_id = ?1 AND sha256 IN (
               SELECT f.disk_sha256 FROM project_files f
                WHERE f.project_id = ?2 AND f.disk = 'present' AND f.held IS NOT 'not_shared'
                  AND NOT EXISTS (SELECT 1 FROM waiting_contents w
                                   WHERE w.project_id = ?2 AND w.sha256 = f.disk_sha256))",
            [waits_in, other],
        )?;
    }
    // One that waits in both is there already: the rest goes with `from`.
    tx.execute(
        "UPDATE OR IGNORE waiting_contents SET project_id = ?2 WHERE project_id = ?1",
        [from, to],
    )?;
    Ok(())
}

/// The person's yes for one file that waited for it, whose content waits no more: it is sent, or
/// held back for what is in it.
fn let_go(tx: &Transaction<'_>, row: &FileRow, project: &crate::ProjectRow) -> Result<()> {
    match hold_for(tx, row, project.read_only, project.bucket)? {
        Some(why) => hold_row(tx, row, why),
        None => {
            move_sync(
                tx,
                row,
                SyncMove::Shared,
                "held = NULL",
                "AND held = ?2",
                &[&HeldBack::NotShared.as_str()],
            )?;
            Ok(())
        }
    }
}

fn hold_row(tx: &Transaction<'_>, row: &FileRow, why: HeldBack) -> Result<()> {
    move_sync(
        tx,
        row,
        SyncMove::Hold(why),
        "held = ?2, answer = NULL",
        "",
        &[&why.as_str()],
    )?;
    Ok(())
}

/// Whether this machine ever had the team's newest version of the file: a person who gave its space
/// back had it, and one whose machine never fetched it can't know what is in it.
fn had_the_head(tx: &Transaction<'_>, r: &FileRow) -> Result<bool> {
    Ok(tx
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM project_file_versions WHERE file_id = ?1 AND sha256 = ?2)",
        )?
        .query_row(params![r.id, r.head_sha256], |r| r.get(0))?)
}

/// [`Store::record_found`].
fn record_found(tx: &Transaction<'_>, c: &DiskChange, now: Millis) -> Result<FileRow> {
    let away = at_path(tx, &c.project, &c.path)?.filter(|r| r.path == c.path && r.away());
    let sha = c.content.as_ref().and_then(|d| d.sha256.as_deref());
    if let Some(r) = away
        && c.content.is_some()
        && !r.on_disk
        && clean(&r)
        && r.write_id.is_none()
        && sha != r.head_sha256.as_deref()
        && !had_the_head(tx, &r)?
    {
        tx.execute(
            "UPDATE project_files SET base_version = 0, base_sha256 = NULL
             WHERE id = ?1 AND disk = 'gone' AND write_id IS NULL",
            [&r.id],
        )?;
    }
    record_change(tx, c, now)
}

fn record_change(tx: &Transaction<'_>, c: &DiskChange, now: Millis) -> Result<FileRow> {
    let project = crate::projects::get(tx, &c.project)?;
    let mut row = at_path(tx, &c.project, &c.path)?;
    // A second file whose name differs only by letter case is a file of its own.
    if row.as_ref().is_some_and(|r| r.path != c.path) {
        if c.content.is_none() {
            return Err(Refusal::new(Code::NotFound).into());
        }
        row = None;
    }
    let disk_now = row.as_ref().and_then(|r| r.disk_sha256.clone());
    if disk_now != c.seen {
        return Err(stale(
            "The file changed on disk since you read it. Read it again.",
        ));
    }
    let Some(stat) = &c.content else {
        let Some(r) = row else {
            return Err(Refusal::new(Code::NotFound).into());
        };
        if !r.on_disk {
            return Ok(r);
        }
        add_version(
            tx,
            &r.id,
            NewVersion {
                kind: VersionKind::Delete,
                content: None,
                at: now,
                made_by: c.made_by,
                session: c.session.as_deref(),
                server_version: None,
            },
        )?;
        let clear = if file_sync_step(r.sync, SyncMove::Changed)? == FileSync::Pending {
            ", held = NULL, answer = NULL"
        } else {
            ""
        };
        move_sync(
            tx,
            &r,
            SyncMove::Changed,
            &format!(
                "disk = 'gone', disk_sha256 = NULL, disk_size = NULL, disk_mtime_ns = NULL,
                 changed_at = ?2{clear}"
            ),
            "AND disk_sha256 IS ?3",
            &[&now.0, &c.seen],
        )?;
        let r = get(tx, &r.id)?;
        if r.sync == FileSync::Pending && r.write_id.is_none() && asks_first(tx, &r)? {
            hold_unshared(tx, &r)?;
        }
        return get(tx, &r.id);
    };
    // A file over the top is never read; a big one is read (its bytes are not kept).
    let over_top = stat.size > TOP_FILE_BYTES;
    let sha = if over_top { None } else { stat.sha256.clone() };
    let too_large = sha.is_none();
    // What takes the place of a content that waits for a yes waits too. But a file of the team that
    // is put back to its version there is the team's again, and so is what is saved in it later. An
    // empty one isn't taken for put back: some programs empty a file before they write it.
    let in_place_of_one = match &row {
        Some(r) => {
            let put_back = stat.size > 0 && is_its_base(r, sha.as_deref());
            !put_back && waits_in_place_of(tx, r)?
        }
        None => false,
    };
    let id = match &row {
        Some(r) => {
            if r.on_disk && r.disk_sha256 == sha && sha.is_some() && r.executable == stat.executable
            {
                // Only the size or the time moved: nothing new.
                tx.execute(
                    "UPDATE project_files SET disk_size = ?2, disk_mtime_ns = ?3 WHERE id = ?1",
                    params![r.id, stat.size, stat.mtime_ns],
                )?;
                return get(tx, &r.id);
            }
            let to_send = file_sync_step(r.sync, SyncMove::Changed)? == FileSync::Pending;
            let (moves, clear): (&[SyncMove], &str) = if !to_send {
                (&[SyncMove::Changed], "")
            } else if name_is_taken(tx, &c.project, &r.path_key, Some(&r.id))? {
                (
                    &[SyncMove::Changed, SyncMove::Hold(HeldBack::BadName)],
                    ", held = 'bad_name', answer = NULL",
                )
            } else {
                (&[SyncMove::Changed], ", held = NULL, answer = NULL")
            };
            let presence = match r.presence {
                Some(p) => Some(presence_step(p, PresenceMove::ChangedHere)?.as_str()),
                None => None,
            };
            move_sync_by(
                tx,
                r,
                moves,
                &format!(
                    "disk = 'present', disk_sha256 = ?2, disk_size = ?3, disk_mtime_ns = ?4,
                     executable = ?5, changed_at = ?6, presence = ?8{clear}"
                ),
                "AND disk_sha256 IS ?7",
                &[
                    &sha,
                    &stat.size,
                    &stat.mtime_ns,
                    &i64::from(stat.executable),
                    &now.0,
                    &c.seen,
                    &presence,
                ],
            )?;
            r.id.clone()
        }
        None => {
            let key = path_key(&c.path);
            let first_hold = if name_is_taken(tx, &c.project, &key, None)? {
                Some(HeldBack::BadName)
            } else if crate::sending::asks_first(&project)
                || content_waits(tx, &c.project, Some(stat.size), sha.as_deref())?
            {
                Some(HeldBack::NotShared)
            } else if over_top {
                Some(HeldBack::OverTop)
            } else if too_large {
                Some(unread(stat.size, project.bucket))
            } else {
                None
            };
            let sync = match first_hold {
                Some(_) => FileSync::HeldBack,
                None => FileSync::Pending,
            };
            tx.execute(
                "INSERT INTO project_files (id, project_id, path, path_key, personal, disk,
                   disk_sha256, disk_size, disk_mtime_ns, executable, sync, held, changed_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, 'present', ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    c.new_id,
                    c.project,
                    c.path,
                    key,
                    i64::from(visibility(&c.path) == Visibility::Personal),
                    sha,
                    stat.size,
                    stat.mtime_ns,
                    i64::from(stat.executable),
                    sync.as_str(),
                    first_hold.map(|h| h.as_str()),
                    now.0
                ],
            )?;
            c.new_id.clone()
        }
    };
    if let Some(sha) = &sha {
        add_version(
            tx,
            &id,
            NewVersion {
                kind: VersionKind::Write,
                content: Some((sha, stat.size, stat.executable)),
                at: now,
                made_by: c.made_by,
                session: c.session.as_deref(),
                server_version: None,
            },
        )?;
    }
    let r = get(tx, &id)?;
    if in_place_of_one || asks_first(tx, &r)? {
        wait_for_a_yes_to(tx, &c.project, stat.size, sha.as_deref())?;
    }
    let still = row
        .and_then(|r| r.held)
        .filter(|h| in_place_of_one && h.outlives_a_change());
    if r.sync == FileSync::Pending
        && let Some(why) = match still {
            Some(why) => Some(why),
            None => hold_for(tx, &r, project.read_only, project.bucket)?,
        }
    {
        // A write in flight is finished first; a file held for its size has no bytes to send.
        if r.write_id.is_none() || size_hold(why) {
            hold_row(tx, &r, why)?;
        }
    }
    get(tx, &id)
}

fn claim_write(tx: &Transaction<'_>, id: &str, new_write_id: &str) -> Result<Option<PendingWrite>> {
    let r = get(tx, id)?;
    let pending = |r: &FileRow| -> Option<PendingWrite> {
        Some(PendingWrite {
            file_id: r.id.clone(),
            project_id: r.project_id.clone(),
            path: r.path.clone(),
            write_id: r.write_id.clone()?,
            sha256: r.write_sha256.clone(),
            base_version: r.write_base?,
            executable: r.write_executable?,
            size: r.write_size,
        })
    };
    if r.write_id.is_some() {
        return Ok(pending(&r));
    }
    if r.sync != FileSync::Pending {
        return Ok(None);
    }
    if !r.on_disk && (r.base_version == 0 || r.head_deleted) {
        // Never sent, or the team deleted it too: nothing to send.
        move_sync(
            tx,
            &r,
            SyncMove::Accepted {
                disk_is_what_was_sent: true,
            },
            "head_deleted = CASE WHEN base_version = 0 THEN head_deleted ELSE 1 END,
             base_sha256 = CASE WHEN base_version = 0 THEN base_sha256 ELSE NULL END,
             base_deleted = CASE WHEN base_version = 0 THEN 0 ELSE 1 END,
             base_version = CASE WHEN base_version = 0 THEN 0 ELSE head_version END",
            "AND write_id IS NULL AND disk = 'gone'",
            &[],
        )?;
        // It was here, and nothing of the team's was: a big one comes now.
        crate::big_files::settle_presence(tx, id, false)?;
        return Ok(None);
    }
    if is_put_back(tx, &r)? {
        // Nothing to send, and a write of what the team had before would only make a conflict copy
        // when somebody saved the file there meanwhile.
        move_sync(
            tx,
            &r,
            SyncMove::Accepted {
                disk_is_what_was_sent: true,
            },
            "changed_at = changed_at",
            "AND write_id IS NULL AND disk_sha256 = base_sha256",
            &[],
        )?;
        return Ok(None);
    }
    let project = crate::projects::get(tx, &r.project_id)?;
    // What waits for a yes can have come into this file while another write of it was on its way, or
    // the project asks first since then.
    if row_waits(tx, &r)? || asks_first(tx, &r)? {
        hold_unshared(tx, &r)?;
        return Ok(None);
    }
    let why = hold_for(tx, &r, false, project.bucket)?.filter(|w| size_hold(*w));
    if let Some(why) = why {
        hold_row(tx, &r, why)?;
        return Ok(None);
    }
    // A big file's write is its upload: the size goes with it, and the id stays until the
    // upload ends.
    let changed = tx.execute(
        "UPDATE project_files SET write_id = ?2, write_sha256 = disk_sha256,
           write_base = base_version, write_executable = executable,
           write_size = CASE WHEN disk = 'present' AND disk_size > ?3 THEN disk_size END
         WHERE id = ?1 AND write_id IS NULL AND sync = 'pending'",
        params![id, new_write_id, MAX_FILE_BYTES as i64],
    )?;
    if changed == 0 {
        return Err(stale("This file changed meanwhile."));
    }
    Ok(pending(&get(tx, id)?))
}

/// The server version, whether it is a delete, and its SHA-256, from a file view.
fn head_of(v: &ProjectFileView) -> (i64, bool, Option<String>) {
    let deleted =
        v.kind.known() == Some(VersionKind::Delete) || v.status.known() != Some(FileStatus::Live);
    (
        v.version,
        deleted,
        if deleted { None } else { v.sha256.clone() },
    )
}

/// Whether the team cleared this file though nobody deleted it: its person was out of the team for
/// longer than the team keeps their personal files. The text on a machine of theirs can be the only
/// one by now, so this takes nothing away here.
fn is_cleared(v: &ProjectFileView) -> bool {
    v.status.known() == Some(FileStatus::Gone) && v.kind.known() != Some(VersionKind::Delete)
}

/// Whether nothing of this file is here: not in the folder, and nothing of it to send.
fn is_idle(r: &FileRow) -> bool {
    !r.on_disk && clean(r) && r.write_id.is_none()
}

/// The file here with the id `from` is `to` from now on. A row that has that id already gives way
/// when nothing of it is here: its history is this one's, before its own.
fn rename_file(tx: &Transaction<'_>, from: &str, to: &str) -> Result<()> {
    if let Some(there) = find(tx, to)? {
        if !is_idle(&there) {
            return Err(Refusal::with_message(
                Code::WrongState,
                "Another file of this machine already has the team's id.",
            )
            .into());
        }
        tx.execute(
            "UPDATE project_file_versions SET n = n + (
               SELECT max(n) FROM project_file_versions WHERE file_id IN (?1, ?2))
             WHERE file_id = ?1",
            params![from, to],
        )?;
        tx.execute(
            "UPDATE project_file_versions SET file_id = ?1 WHERE file_id = ?2",
            params![from, to],
        )?;
        crate::session_links::move_plan(tx, to, from)?;
        tx.execute("DELETE FROM project_files WHERE id = ?1", [to])?;
        tx.execute(
            "UPDATE project_files SET plan_of_session = coalesce(plan_of_session, ?2) WHERE id = ?1",
            params![from, there.plan_of_session],
        )?;
    }
    tx.execute_batch("PRAGMA defer_foreign_keys = ON;")?;
    tx.execute(
        "UPDATE project_files SET id = ?2 WHERE id = ?1",
        params![from, to],
    )?;
    tx.execute(
        "UPDATE project_file_versions SET file_id = ?2 WHERE file_id = ?1",
        params![from, to],
    )?;
    tx.execute(
        "UPDATE project_files SET conflict_of = ?2 WHERE conflict_of = ?1",
        params![from, to],
    )?;
    tx.execute(
        "UPDATE file_transfers SET file_id = ?2 WHERE file_id = ?1",
        params![from, to],
    )?;
    crate::session_links::move_plan(tx, from, to)
}

/// Forgets what the file knows of the team: that was of another file, and each one counts its
/// versions apart. A write of it that is on its way goes on from nothing too.
fn forget_the_teams(tx: &Transaction<'_>, id: &str) -> Result<FileRow> {
    count_from(tx, id, 0)
}

/// [`forget_the_teams`], but for the content the file is based on: that is the team's `version`, and
/// the newest known. 0: it is based on nothing of the team's.
fn count_from(tx: &Transaction<'_>, id: &str, version: i64) -> Result<FileRow> {
    tx.execute(
        "UPDATE project_files SET base_version = ?2, head_version = ?2,
           base_sha256 = CASE WHEN ?2 > 0 THEN base_sha256 END,
           head_sha256 = CASE WHEN ?2 > 0 THEN base_sha256 END,
           base_deleted = CASE WHEN ?2 > 0 THEN base_deleted ELSE 0 END,
           head_deleted = CASE WHEN ?2 > 0 THEN base_deleted ELSE 0 END,
           write_base = CASE WHEN write_id IS NULL THEN NULL ELSE ?2 END,
           fetch_failed = NULL, fetch_failed_version = NULL
         WHERE id = ?1",
        params![id, version],
    )?;
    tx.execute(
        "UPDATE project_file_versions SET server_version = NULL WHERE file_id = ?1",
        [id],
    )?;
    get(tx, id)
}

/// The team has another file at the path of `r`, and `r` is that one from now on (`now`, as the
/// server has it). It can have the id of `r`: a file made anew, with fewer versions than the one that
/// `r` is based on. When another file here has that id already, `r` stays as it is.
fn become_file(tx: &Transaction<'_>, r: FileRow, now: &ProjectFileView) -> Result<FileRow> {
    let id = now.id.as_str();
    let (head, deleted, sha) = head_of(now);
    if id != r.id {
        if find(tx, id)?.is_some_and(|there| !is_idle(&there)) {
            return Ok(r);
        }
        rename_file(tx, &r.id, id)?;
    } else if head >= r.base_version {
        return Ok(r);
    }
    forget_the_teams(tx, id)?;
    tx.execute(
        "UPDATE project_files SET head_version = ?2, head_deleted = ?3, head_sha256 = ?4
         WHERE id = ?1",
        params![id, head, i64::from(deleted), sha],
    )?;
    crate::big_files::note_stored(tx, id, now)?;
    get(tx, id)
}

/// `r` is a conflict that isn't in place yet, and the team has `v` at its path. The conflict ends
/// with that one when it is newer than what its answer names: a later version of the same file, or
/// the file that took the path since.
fn conflict_hears_of(tx: &Transaction<'_>, r: &FileRow, v: &ProjectFileView) -> Result<()> {
    let mut body: ErrorBody = serde_json::from_str(r.answer.as_deref().unwrap_or("null"))?;
    let Some(Current::ProjectFile(now)) = &mut body.current else {
        return Err(bad("The conflict's answer names no file."));
    };
    let (version, deleted, _) = head_of(v);
    let newer = if now.file.id == v.id {
        now.file.version < version
    } else {
        now.file.seq < v.seq && !deleted
    };
    if newer {
        now.file = v.clone();
        tx.execute(
            "UPDATE project_files SET answer = ?2 WHERE id = ?1 AND sync = 'conflict'",
            params![r.id, serde_json::to_string(&body)?],
        )?;
    }
    Ok(())
}

fn settle_write(
    tx: &Transaction<'_>,
    write_id: &str,
    mv: SyncMove,
    answer: &WriteAnswer,
) -> Result<FileRow> {
    let mut stored: Option<&ProjectFileView> = None;
    let Some(mut r) = query(tx, "f.write_id = ?1", [write_id])?.into_iter().next() else {
        return Err(Refusal::with_message(
            Code::NotFound,
            "No write in flight has this id: it was settled already.",
        )
        .into());
    };
    match (mv, answer) {
        (SyncMove::Accepted { .. }, WriteAnswer::Stored(view) | WriteAnswer::Created(view)) => {
            // A file made by a write that names a version: the version was of another file, and so
            // is one that the row had under another id.
            let made = matches!(answer, WriteAnswer::Created(_));
            if view.id.as_str() != r.id {
                rename_file(tx, &r.id, view.id.as_str())?;
                r = forget_the_teams(tx, view.id.as_str())?;
            } else if made && r.write_base.is_some_and(|base| base > 0) {
                r = forget_the_teams(tx, &r.id)?;
            }
            stored = Some(view);
            let (head, head_deleted, head_sha) = if is_cleared(view) && r.write_sha256.is_some() {
                // The team took it and cleared the file before its answer came. What was sent is the
                // newest that this machine hears of, and it stays here as any cleared file does.
                let sent_on = r.write_base.unwrap_or(r.base_version);
                (
                    (sent_on + 1).min(view.version),
                    false,
                    r.write_sha256.clone(),
                )
            } else {
                head_of(view)
            };
            // A write sent again is answered with the file as it is now. When that isn't what
            // this write made (a teammate wrote or deleted it since), the base is what was
            // sent, one version after the base it was sent on, and the head is still to fetch.
            let made_this = if head_deleted {
                r.write_sha256.is_none()
            } else {
                head_sha == r.write_sha256
            };
            let (version, deleted, sha) = if made_this {
                (head, head_deleted, head_sha.clone())
            } else {
                let sent_on = r.write_base.unwrap_or(r.base_version);
                (
                    (sent_on + 1).min(head - 1),
                    r.write_sha256.is_none(),
                    r.write_sha256.clone(),
                )
            };
            tx.execute(
                "UPDATE project_file_versions SET server_version = ?3
                 WHERE file_id = ?1 AND server_version IS NULL AND n = (
                   SELECT max(n) FROM project_file_versions WHERE file_id = ?1 AND sha256 IS ?2)",
                params![r.id, r.write_sha256, version],
            )?;
            // Decided here, under the lock, whatever the caller saw: nobody edited meanwhile.
            let same = if r.on_disk {
                r.disk_sha256.is_some()
                    && r.disk_sha256 == r.write_sha256
                    && Some(r.executable) == r.write_executable
            } else {
                r.write_sha256.is_none()
            };
            let set = "base_version = ?2, base_sha256 = ?3, base_deleted = ?4,
                 head_deleted = CASE WHEN ?6 >= head_version THEN ?7 ELSE head_deleted END,
                 head_sha256 = CASE WHEN ?6 >= head_version THEN ?8 ELSE head_sha256 END,
                 head_version = max(head_version, ?6),
                 write_id = NULL, write_sha256 = NULL, write_base = NULL,
                 write_executable = NULL, write_size = NULL, answer = NULL";
            let args: [&dyn rusqlite::ToSql; 7] = [
                &version,
                &sha,
                &i64::from(deleted),
                &write_id,
                &head,
                &i64::from(head_deleted),
                &head_sha,
            ];
            if r.sync == FileSync::HeldBack {
                // Newer content was held back while this write was on its way: the team's facts
                // are kept, and the file stays held.
                tx.execute(
                    &format!("UPDATE project_files SET {set} WHERE id = ?1 AND write_id = ?5"),
                    params![
                        r.id,
                        version,
                        sha,
                        i64::from(deleted),
                        write_id,
                        head,
                        i64::from(head_deleted),
                        head_sha
                    ],
                )?;
            } else {
                move_sync(
                    tx,
                    &r,
                    SyncMove::Accepted {
                        disk_is_what_was_sent: same,
                    },
                    set,
                    "AND write_id = ?5",
                    &args,
                )?;
            }
        }
        (SyncMove::Stale, WriteAnswer::Refused(body)) => {
            let Some(Current::ProjectFile(now)) = &body.current else {
                return Err(bad("A stale answer names the file now."));
            };
            stored = Some(&now.file);
            if body.error.code.known() != Some(Code::Stale) || now.conflict_copy.is_none() {
                return Err(bad(
                    "A stale answer with its conflict copy settles as stale.",
                ));
            }
            let (version, deleted, sha) = head_of(&now.file);
            let json = serde_json::to_string(body)?;
            move_sync(
                tx,
                &r,
                SyncMove::Stale,
                "answer = ?2, held = NULL,
                 head_deleted = CASE WHEN ?3 >= head_version THEN ?4 ELSE head_deleted END,
                 head_sha256 = CASE WHEN ?3 >= head_version THEN ?6 ELSE head_sha256 END,
                 head_version = max(head_version, ?3)",
                "AND write_id = ?5",
                &[&json, &version, &i64::from(deleted), &write_id, &sha],
            )?;
        }
        (SyncMove::DeleteDropped { .. }, WriteAnswer::Refused(body)) => {
            let Some(Current::ProjectFile(now)) = &body.current else {
                return Err(bad("A stale answer names the file now."));
            };
            if body.error.code.known() != Some(Code::Stale)
                || now.conflict_copy.is_some()
                || r.write_sha256.is_some()
            {
                return Err(bad(
                    "Only a delete answered stale with no conflict copy is dropped.",
                ));
            }
            // The list may have said it already, so nothing else tells whether the file comes here.
            stored = Some(&now.file);
            let (version, deleted, sha) = head_of(&now.file);
            // Decided here, under the lock: still gone, or a new file at the path meanwhile,
            // which goes on its old base and meets the team's version as a conflict.
            let gone = !r.on_disk;
            let set = "head_deleted = CASE WHEN ?2 >= head_version THEN ?3 ELSE head_deleted END,
                 head_sha256 = CASE WHEN ?2 >= head_version THEN ?4 ELSE head_sha256 END,
                 head_version = max(head_version, ?2),
                 base_version = CASE WHEN disk = 'gone' THEN 0 ELSE base_version END,
                 base_sha256 = CASE WHEN disk = 'gone' THEN NULL ELSE base_sha256 END,
                 base_deleted = CASE WHEN disk = 'gone' THEN 0 ELSE base_deleted END,
                 write_id = NULL, write_sha256 = NULL, write_base = NULL,
                 write_executable = NULL, write_size = NULL, answer = NULL";
            let args: [&dyn rusqlite::ToSql; 4] = [&version, &i64::from(deleted), &sha, &write_id];
            if r.sync == FileSync::HeldBack {
                tx.execute(
                    &format!("UPDATE project_files SET {set} WHERE id = ?1 AND write_id = ?5"),
                    params![r.id, version, i64::from(deleted), sha, write_id],
                )?;
            } else {
                move_sync(
                    tx,
                    &r,
                    SyncMove::DeleteDropped {
                        disk_is_what_was_sent: gone,
                    },
                    set,
                    "AND write_id = ?5",
                    &args,
                )?;
            }
        }
        (SyncMove::Refused, WriteAnswer::Refused(body)) => {
            let code = body.error.code.known();
            if !code.is_some_and(push_refusal_settles) {
                return Err(bad("This refusal doesn't settle a write: it waits."));
            }
            let json = serde_json::to_string(body)?;
            move_sync(
                tx,
                &r,
                SyncMove::Refused,
                "answer = ?2, held = NULL, write_id = NULL, write_sha256 = NULL,
                 write_base = NULL, write_executable = NULL, write_size = NULL",
                "AND write_id = ?3",
                &[&json, &write_id],
            )?;
        }
        _ => return Err(bad("The move doesn't match the server's answer.")),
    }
    if let Some(view) = stored {
        crate::big_files::note_stored(tx, &r.id, view)?;
        crate::big_files::settle_presence(tx, &r.id, false)?;
    }
    get(tx, &r.id)
}

/// Moves the files refused `quota_full` back to `pending`: the files in the database
/// (`big = false`), whose room is the project's, or the big files (`big = true`), whose room
/// is the team's bucket.
pub(crate) fn rearm_quota_refused(tx: &Transaction<'_>, project: &str, big: bool) -> Result<usize> {
    let to = file_sync_step(FileSync::Refused, SyncMove::QuotaEnded)?;
    let size = if big {
        "coalesce(disk_size, 0) > ?2"
    } else {
        "coalesce(disk_size, 0) <= ?2"
    };
    Ok(tx.execute(
        &format!(
            "UPDATE project_files SET sync = '{}', answer = NULL
             WHERE project_id = ?1 AND sync = '{}' AND write_id IS NULL
               AND json_extract(answer, '$.error.code') = 'quota_full' AND {size}",
            to.as_str(),
            FileSync::Refused.as_str()
        ),
        params![project, MAX_FILE_BYTES as i64],
    )?)
}

fn forget_purged(tx: &Transaction<'_>, r: &FileRow, whole: bool) -> Result<Vec<String>> {
    let done = r.disk_sha256.is_none()
        && !r.on_disk
        && r.sync == FileSync::Synced
        && r.write_id.is_none()
        && r.head_deleted;
    let mut freed: Vec<String> = {
        let mut stmt = tx.prepare_cached(
            "SELECT sha256 FROM project_file_versions WHERE file_id = ?1 AND sha256 IS NOT NULL",
        )?;
        stmt.query_map([&r.id], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?
    };
    if whole && done {
        tx.execute(
            "DELETE FROM project_file_versions WHERE file_id = ?1",
            [&r.id],
        )?;
        tx.execute("DELETE FROM project_files WHERE id = ?1", [&r.id])?;
    } else {
        let keep: Vec<&str> = [
            r.disk_sha256.as_deref(),
            r.write_sha256.as_deref(),
            r.base_sha256.as_deref(),
            r.head_sha256.as_deref().filter(|_| !r.head_deleted),
        ]
        .into_iter()
        .flatten()
        .collect();
        freed.retain(|sha| !keep.contains(&sha.as_str()));
        // The newest version of each content still stood on stays, the rest goes.
        tx.execute(
            "DELETE FROM project_file_versions WHERE file_id = ?1 AND (sha256 IS NULL OR (
               sha256 NOT IN (SELECT value FROM json_each(?2))))
               AND n < (SELECT max(n) FROM project_file_versions WHERE file_id = ?1)",
            params![r.id, serde_json::to_string(&keep)?],
        )?;
    }
    freed.sort();
    freed.dedup();
    let mut out = Vec::new();
    for sha in freed {
        let used: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM project_file_versions WHERE sha256 = ?1)
               OR EXISTS (SELECT 1 FROM project_files WHERE disk_sha256 = ?1
                          OR base_sha256 = ?1 OR write_sha256 = ?1 OR head_sha256 = ?1)",
            [&sha],
            |row| row.get(0),
        )?;
        if !used {
            out.push(sha);
        }
    }
    Ok(out)
}

pub(crate) fn bad(why: &str) -> StoreError {
    Refusal::with_message(Code::BadInput, why).into()
}

pub(crate) fn clean(r: &FileRow) -> bool {
    matches!(r.sync, FileSync::Synced)
        || (r.sync == FileSync::HeldBack && r.held == Some(HeldBack::ReadOnly))
}

fn todo_for(r: FileRow) -> HeadSeen {
    if !clean(&r) {
        return HeadSeen::Later(r);
    }
    if r.head_version <= r.base_version {
        return HeadSeen::Current(r);
    }
    match (r.head_deleted, r.on_disk) {
        (true, true) => HeadSeen::Remove(r),
        (true, false) => HeadSeen::Current(r),
        (false, _) => HeadSeen::Fetch(r),
    }
}

/// Whether the file here, with an id that isn't `v`'s, has an older version of `v`. The team has one
/// live file at a path, so one here that it has not deleted is that one, under an id the team never
/// had: a conflict's original kept its own before 0.2.21. Deleted ones the team can have many at a
/// path, so for a deleted `v` it is only possible.
fn is_older_one_of(local: &FileRow, v: &ProjectFileView) -> bool {
    let (version, _, sha) = head_of(v);
    (local.on_disk || local.away())
        && !local.head_deleted
        && !is_cleared(v)
        && local.write_id.is_none()
        && local.base_version > 0
        && (local.base_version < version
            || (local.base_version, &local.base_sha256) == (version, &sha))
}

/// [`Store::record_head`]. `unknown`: an id of a file here that the team has no file for.
fn record_head(
    tx: &Transaction<'_>,
    project: &str,
    v: &ProjectFileView,
    sandbox: bool,
    unknown: Option<&str>,
) -> Result<HeadSeen> {
    let p = crate::projects::get(tx, project)?;
    let (version, deleted, sha) = head_of(v);
    let known = find(tx, v.id.as_str())?;
    if known.as_ref().is_some_and(|r| r.project_id != project) {
        return Err(bad("This file belongs to another project here."));
    }
    // The path becomes a file name on this machine: only a path the rules allow.
    if known.is_none() && check_path(&v.path).is_err() {
        return Ok(HeadSeen::BadPath);
    }
    let other = at_path(tx, project, &v.path)?.filter(|r| r.id != v.id.as_str());
    if let Some(local) = &other {
        if local.on_disk && local.sync == FileSync::Conflict {
            conflict_hears_of(tx, local, v)?;
        }
        if known.as_ref().is_none_or(is_idle) && is_older_one_of(local, v) {
            if deleted && unknown != Some(local.id.as_str()) {
                if known.is_some() {
                    record_known(tx, &p, v, sandbox)?;
                }
                return Ok(HeadSeen::MaybeThis(local.clone()));
            }
            rename_file(tx, &local.id, v.id.as_str())?;
            return record_known(tx, &p, v, sandbox);
        }
    }
    if known.is_some() {
        return record_known(tx, &p, v, sandbox);
    }
    if let Some(local) = other.filter(|r| r.on_disk) {
        let leaves = local.head_deleted
            && !deleted
            && local.sync != FileSync::Conflict
            && (clean(&local) || local.write_id.is_some());
        return Ok(match leaves {
            true => HeadSeen::PathLeaves(local),
            false => HeadSeen::PathTaken(local),
        });
    }
    let (sync, held) = if p.read_only {
        (FileSync::HeldBack, Some(HeldBack::ReadOnly))
    } else {
        (FileSync::Synced, None)
    };
    tx.execute(
        "INSERT INTO project_files (id, project_id, path, path_key, personal, disk, head_version,
           head_deleted, sync, held, conflict_of, changed_at, head_sha256)
         VALUES (?1, ?2, ?3, ?4, ?5, 'gone', ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            v.id.as_str(),
            project,
            v.path,
            path_key(&v.path),
            i64::from(visibility(&v.path) == Visibility::Personal),
            version,
            i64::from(deleted),
            sync.as_str(),
            held.map(|h| h.as_str()),
            v.conflict_of.as_ref().map(|c| c.file.as_str()),
            v.changed_at.0,
            sha
        ],
    )?;
    crate::big_files::note_stored(tx, v.id.as_str(), v)?;
    crate::big_files::settle_presence(tx, v.id.as_str(), sandbox)?;
    Ok(todo_for(get(tx, v.id.as_str())?))
}

/// [`record_head`] of a file that has a row here, by its id.
fn record_known(
    tx: &Transaction<'_>,
    p: &crate::ProjectRow,
    v: &ProjectFileView,
    sandbox: bool,
) -> Result<HeadSeen> {
    let id = v.id.as_str();
    let (version, deleted, sha) = head_of(v);
    let conflict_of = v.conflict_of.as_ref().map(|c| c.file.as_str());
    let r = get(tx, id)?;
    if is_cleared(v) && r.on_disk && r.write_id.is_none() {
        // The team has no bytes of it to free this machine's for, and nothing newer comes.
        crate::big_files::leave_bucket(tx, &r)?;
        return Ok(todo_for(count_from(tx, id, r.base_version)?));
    }
    if r.head_version > version || (r.head_version == version && r.head_sha256 != sha) {
        return Ok(HeadSeen::Earlier(r));
    }
    tx.execute(
        "UPDATE project_files SET head_version = ?2, head_deleted = ?3, conflict_of = ?4,
           head_sha256 = ?5
         WHERE id = ?1 AND head_version < ?2",
        params![id, version, i64::from(deleted), conflict_of, sha],
    )?;
    // A copy kept as a file of its own ("keep both") gets no new version: only its link to
    // the file it was meant for goes.
    if conflict_of.is_none() {
        tx.execute(
            "UPDATE project_files SET conflict_of = NULL
             WHERE id = ?1 AND head_version <= ?2 AND conflict_of IS NOT NULL",
            params![id, version],
        )?;
    }
    crate::big_files::note_stored(tx, id, v)?;
    crate::big_files::settle_presence(tx, id, sandbox)?;
    let r = get(tx, id)?;
    // Its delete here waited for a yes, and the team deleted it too: nothing waits any more.
    if r.held == Some(HeldBack::NotShared) && !r.on_disk && r.head_deleted {
        let_go(tx, &r, p)?;
    }
    Ok(todo_for(get(tx, id)?))
}

/// [`Store::count_again`].
fn count_again(
    tx: &Transaction<'_>,
    asked: &FileRow,
    its: &ProjectFileVersions,
    sandbox: bool,
) -> Result<HeadSeen> {
    let id = asked.id.as_str();
    let r = get(tx, id)?;
    if its.file.id.as_str() != id || r != *asked || r.write_id.is_some() {
        return Err(stale("This file changed meanwhile."));
    }
    let Some(version) = r.based_on(its) else {
        return Ok(HeadSeen::Current(r));
    };
    let project = crate::projects::get(tx, &r.project_id)?;
    let others_text = version == 0 && r.on_disk && r.sync == FileSync::Synced;
    let big = crate::big_files::place_of(&its.file) == Some(Place::Bucket);
    if others_text && big {
        let set = "base_version = 0, base_sha256 = NULL";
        move_sync(tx, &r, SyncMove::Changed, set, "", &[])?;
        let r = get(tx, id)?;
        if let Some(why) = hold_for(tx, &r, project.read_only, project.bucket)? {
            hold_row(tx, &r, why)?;
        }
    } else if others_text {
        tx.execute(
            "UPDATE project_files SET disk = 'gone', disk_sha256 = NULL, disk_size = NULL,
               disk_mtime_ns = NULL, base_version = 0, base_sha256 = NULL
             WHERE id = ?1",
            [id],
        )?;
    }
    count_from(tx, id, version)?;
    record_known(tx, &project, &its.file, sandbox)
}

/// The team has no file any more of the row `asked`, which is still as it was: neither its newest
/// version nor a list of changes comes any more. What is here stays as it is, and the row knows of
/// nothing newer ([`is_cleared`]). `stale` when it changed since.
fn head_is_gone(tx: &Transaction<'_>, asked: &FileRow) -> Result<FileRow> {
    let r = get(tx, &asked.id)?;
    if r != *asked || r.write_id.is_some() {
        return Err(stale("This file changed meanwhile."));
    }
    crate::big_files::leave_bucket(tx, &r)?;
    let base = get(tx, &r.id)?.base_version;
    count_from(tx, &r.id, base)
}

/// The same for the file that the conflict `asked` ends with: it ends as if the team had deleted that
/// one.
fn conflict_is_gone(tx: &Transaction<'_>, asked: &FileRow) -> Result<()> {
    let mut body: ErrorBody = serde_json::from_str(asked.answer.as_deref().unwrap_or("null"))?;
    let Some(Current::ProjectFile(now)) = &mut body.current else {
        return Err(bad("The conflict's answer names no file."));
    };
    now.file.status = FileStatus::Gone.into();
    (now.file.sha256, now.file.size, now.file.stored) = (None, None, None);
    let n = tx.execute(
        "UPDATE project_files SET answer = ?2 WHERE id = ?1 AND sync = 'conflict' AND answer = ?3",
        params![asked.id, serde_json::to_string(&body)?, asked.answer],
    )?;
    if n == 0 {
        return Err(stale("This conflict changed meanwhile."));
    }
    Ok(())
}

fn pulled(
    tx: &Transaction<'_>,
    id: &str,
    version: i64,
    sha256: Option<&str>,
    on_disk: Option<&DiskStat>,
    session: Option<&str>,
    now: Millis,
) -> Result<FileRow> {
    let r = get(tx, id)?;
    // A read-only file the agent changed anyway gets the team's version back, even the version
    // it already had (plan 07, 6.3).
    let put_back = r.sync == FileSync::HeldBack && r.held == Some(HeldBack::ReadOnly);
    if r.base_version > version || (r.base_version == version && !put_back) {
        return Ok(r);
    }
    if on_disk.and_then(|d| d.sha256.as_deref()) != sha256 {
        return Err(bad("What is on disk isn't the version pulled."));
    }
    if r.sync == FileSync::HeldBack && r.held != Some(HeldBack::ReadOnly) {
        return Err(stale("This file is held back here: it isn't replaced."));
    }
    let d = on_disk;
    move_sync(
        tx,
        &r,
        SyncMove::Pulled,
        "held = NULL, base_version = ?2, base_sha256 = ?3, base_deleted = ?4,
         head_deleted = CASE WHEN ?2 >= head_version THEN ?4 ELSE head_deleted END,
         head_sha256 = CASE WHEN ?2 >= head_version THEN ?3 ELSE head_sha256 END,
         head_version = max(head_version, ?2),
         disk = CASE WHEN ?3 IS NULL THEN 'gone' ELSE 'present' END,
         disk_sha256 = ?3, disk_size = ?5, disk_mtime_ns = ?6,
         executable = coalesce(?7, executable), changed_at = ?8",
        "AND ((base_version < ?2 AND disk_sha256 IS base_sha256)
              OR (held = ?9 AND base_version <= ?2))",
        &[
            &version,
            &sha256,
            &i64::from(sha256.is_none()),
            &d.map(|d| d.size),
            &d.map(|d| d.mtime_ns),
            &d.map(|d| i64::from(d.executable)),
            &now.0,
            &HeldBack::ReadOnly.as_str(),
        ],
    )?;
    match (sha256, d) {
        (Some(sha), Some(d)) => add_version(
            tx,
            id,
            NewVersion {
                kind: VersionKind::Write,
                content: Some((sha, d.size, d.executable)),
                at: now,
                made_by: VersionSource::Team,
                session,
                server_version: Some(version),
            },
        )?,
        _ => add_version(
            tx,
            id,
            NewVersion {
                kind: VersionKind::Delete,
                content: None,
                at: now,
                made_by: VersionSource::Team,
                session,
                server_version: Some(version),
            },
        )?,
    }
    get(tx, id)
}

/// How the core placed a conflict of a big file, whose bytes are not in the blob folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BigPlaced {
    /// The file was moved to the copy's path by a rename, so the copy is here: its time.
    /// `None`: the file was edited again before; the copy is only in the bucket (not here).
    pub copy_moved_ns: Option<i64>,
    /// The team's newest of the original is in the bucket, and not put in the folder now: the
    /// original is not on disk, `coming` or `not_here` as a new big version is.
    pub original_away: bool,
    /// A sandbox's pass: the team's newest is `not_here`, never `coming` by itself
    /// (`rules::project_presence::first_presence`).
    pub sandbox: bool,
}

fn conflict_placed(
    tx: &Transaction<'_>,
    id: &str,
    copy: &ProjectFileView,
    disk_is_what_was_sent: bool,
    big: Option<BigPlaced>,
) -> Result<FileRow> {
    let placed = find(tx, copy.id.as_str())?;
    // Placed before, and the file has the team's id since: the copy says which.
    let renamed = || placed.as_ref().and_then(|c| c.conflict_of.as_deref());
    let r = match find(tx, id)? {
        Some(r) => r,
        None => get(tx, renamed().unwrap_or(id))?,
    };
    if r.sync != FileSync::Conflict {
        return match placed {
            Some(_) => Ok(r),
            None => Err(Refusal::new(Code::WrongState).into()),
        };
    }
    let body: ErrorBody = serde_json::from_str(r.answer.as_deref().unwrap_or("null"))?;
    let Some(Current::ProjectFile(now)) = body.current else {
        return Err(bad("The conflict's answer names no file."));
    };
    let Some(sent) = r.write_sha256.clone() else {
        return Err(bad("A delete has no conflict copy."));
    };
    // 1. The copy, with the bytes that were sent. The server names its path.
    check_path(&copy.path)?;
    if find(tx, copy.id.as_str())?.is_none() {
        let size = copy.size.unwrap_or_default();
        let executable = r.write_executable.unwrap_or(false);
        // A big file's copy is here only when the file itself was moved to its path.
        let here = big.is_none_or(|b| b.copy_moved_ns.is_some());
        tx.execute(
            "INSERT INTO project_files (id, project_id, path, path_key, personal, disk, disk_sha256,
               disk_size, disk_mtime_ns, executable, base_version, base_sha256, head_version,
               head_sha256, sync, conflict_of, changed_at, presence)
             VALUES (?1, ?2, ?3, ?4, ?5, CASE WHEN ?11 THEN 'present' ELSE 'gone' END,
               CASE WHEN ?11 THEN ?6 END, CASE WHEN ?11 THEN ?7 END, ?12, ?8, 1, ?6, 1, ?6,
               'synced', ?9, ?10, CASE WHEN ?11 THEN NULL ELSE 'not_here' END)",
            params![
                copy.id.as_str(),
                r.project_id,
                copy.path,
                path_key(&copy.path),
                i64::from(visibility(&copy.path) == Visibility::Personal),
                sent,
                size,
                i64::from(executable),
                r.id,
                copy.changed_at.0,
                here,
                big.and_then(|b| b.copy_moved_ns),
            ],
        )?;
        add_version(
            tx,
            copy.id.as_str(),
            NewVersion {
                kind: VersionKind::Write,
                content: Some((&sent, size, executable)),
                at: Millis(copy.changed_at.0),
                made_by: VersionSource::Team,
                session: None,
                server_version: Some(1),
            },
        )?;
        crate::big_files::note_stored(tx, copy.id.as_str(), copy)?;
        crate::big_files::settle_presence(tx, copy.id.as_str(), false)?;
    }
    // 2. or 3. The original: the file that the team has at the path, also when this machine made
    // its own before it saw that one.
    let r = become_file(tx, r, &now.file)?;
    let id = r.id.as_str();
    let (head, deleted, head_sha) = head_of(&now.file);
    let unchanged = r.on_disk && r.disk_sha256.as_deref() == Some(sent.as_str());
    if disk_is_what_was_sent && big.is_some_and(|b| b.original_away) {
        if !unchanged {
            return Err(stale("The file was edited again: it keeps its bytes."));
        }
        // The file went to the copy's path; the team's newest comes as any big version does.
        let away = rules::project_presence::first_presence(
            now.file.size.unwrap_or(0).max(0) as u64,
            crate::big_files::settings(tx)?.fetch_up_to,
            big.is_some_and(|b| b.sandbox),
        );
        move_sync(
            tx,
            &r,
            SyncMove::Resolved {
                disk_is_what_was_sent: true,
            },
            "answer = NULL, write_id = NULL, write_sha256 = NULL, write_base = NULL,
             write_executable = NULL, write_size = NULL, base_version = ?2, base_sha256 = ?3,
             base_deleted = 0, head_deleted = CASE WHEN ?2 >= head_version THEN 0 ELSE head_deleted END,
             head_sha256 = CASE WHEN ?2 >= head_version THEN ?3 ELSE head_sha256 END,
             head_version = max(head_version, ?2), disk = 'gone', disk_sha256 = NULL,
             disk_size = NULL, disk_mtime_ns = NULL, presence = ?4",
            "AND disk_sha256 IS ?5",
            &[&head, &head_sha, &away.as_str(), &sent],
        )?;
        crate::big_files::note_stored(tx, id, &now.file)?;
        return get(tx, id);
    }
    if disk_is_what_was_sent {
        if !unchanged {
            return Err(stale("The file was edited again: it keeps its bytes."));
        }
        let sha = head_sha;
        move_sync(
            tx,
            &r,
            SyncMove::Resolved {
                disk_is_what_was_sent: true,
            },
            "answer = NULL, write_id = NULL, write_sha256 = NULL, write_base = NULL,
             write_executable = NULL, write_size = NULL, base_version = ?2, base_sha256 = ?3, base_deleted = ?4,
             head_deleted = CASE WHEN ?2 >= head_version THEN ?4 ELSE head_deleted END,
             head_sha256 = CASE WHEN ?2 >= head_version THEN ?3 ELSE head_sha256 END,
             head_version = max(head_version, ?2),
             disk = CASE WHEN ?3 IS NULL THEN 'gone' ELSE 'present' END, disk_sha256 = ?3,
             disk_size = ?5, disk_mtime_ns = NULL, executable = ?6",
            "AND disk_sha256 IS ?7",
            &[
                &head,
                &sha,
                &i64::from(deleted),
                &now.file.size,
                &i64::from(now.file.executable),
                &sent,
            ],
        )?;
        if let Some(sha) = &sha {
            add_version(
                tx,
                id,
                NewVersion {
                    kind: VersionKind::Write,
                    content: Some((sha, now.file.size.unwrap_or_default(), now.file.executable)),
                    at: Millis(now.file.changed_at.0),
                    made_by: VersionSource::Team,
                    session: None,
                    server_version: Some(head),
                },
            )?;
        }
    } else {
        move_sync(
            tx,
            &r,
            SyncMove::Resolved {
                disk_is_what_was_sent: false,
            },
            "answer = NULL, write_id = NULL, write_sha256 = NULL, write_base = NULL,
             write_executable = NULL, write_size = NULL",
            "",
            &[],
        )?;
    }
    get(tx, id)
}

fn reissue_file(tx: &Transaction<'_>, id: &str, new_id: &str) -> Result<FileRow> {
    let r = get(tx, id)?;
    if r.sync == FileSync::Conflict {
        return Err(Refusal::with_message(
            Code::WrongState,
            "Put the conflict's two files in place first.",
        )
        .into());
    }
    rename_file(tx, id, new_id)?;
    let r = get(tx, new_id)?;
    let to = if r.sync == FileSync::HeldBack {
        FileSync::HeldBack
    } else if r.on_disk {
        file_sync_step(r.sync, SyncMove::Changed)?
    } else {
        FileSync::Synced
    };
    tx.execute(
        "UPDATE project_files SET base_version = 0, base_sha256 = NULL, base_deleted = 0,
           head_version = 0,
           head_deleted = 0, head_sha256 = NULL, write_id = NULL, write_sha256 = NULL, write_base = NULL,
           write_executable = NULL, write_size = NULL, conflict_of = NULL,
           answer = CASE WHEN ?2 IN ('refused','conflict') THEN answer ELSE NULL END,
           presence = CASE WHEN disk = 'present' THEN presence END,
           sync = ?2 WHERE id = ?1",
        params![new_id, to.as_str()],
    )?;
    tx.execute(
        "UPDATE project_file_versions SET server_version = NULL WHERE file_id = ?1",
        [new_id],
    )?;
    get(tx, new_id)
}

/// Forgets what the team had of a project's files: every file becomes a file of this machine
/// again, to be sent as new. Used when a project leaves a team, or merges into another one.
pub(crate) fn forget_server(tx: &Transaction<'_>, project: &str) -> Result<()> {
    tx.execute(
        "UPDATE project_files SET base_version = 0, base_sha256 = NULL, base_deleted = 0,
           head_version = 0,
           head_deleted = 0, head_sha256 = NULL, write_id = NULL, write_sha256 = NULL, write_base = NULL,
           write_executable = NULL, write_size = NULL, conflict_of = NULL, answer = NULL,
           sync = CASE WHEN held IS NOT NULL THEN 'held_back'
                       WHEN disk = 'present' THEN 'pending' ELSE 'synced' END,
           presence = CASE WHEN disk = 'present' THEN presence END
         WHERE project_id = ?1",
        [project],
    )?;
    tx.execute(
        "UPDATE project_file_versions SET server_version = NULL
         WHERE file_id IN (SELECT id FROM project_files WHERE project_id = ?1)",
        [project],
    )?;
    Ok(())
}

/// Files of `from` that `to` has too, with the same name and content, are gone from `from`: `to`'s
/// is the one that stays when the two become one project. Their history stays, and a session's
/// saved plan is `to`'s file from now on, as is the plan that went along with a link between
/// sessions. A yes for one of them is one for that content: `to`'s doesn't wait for its own
/// ([`HeldBack::NotShared`]).
pub(crate) fn yield_twins(tx: &Transaction<'_>, from: &str, to: &str) -> Result<()> {
    let twins: Vec<(String, String, Option<String>)> = {
        let mut stmt = tx.prepare_cached(
            "SELECT a.id, b.id, a.plan_of_session
             FROM project_files a JOIN project_files b ON b.path = a.path
             WHERE a.project_id = ?1 AND b.project_id = ?2
               AND a.disk = 'present' AND b.disk = 'present' AND a.disk_sha256 = b.disk_sha256",
        )?;
        stmt.query_map([from, to], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?
    };
    let project = crate::projects::get(tx, to)?;
    for (twin, stays, plan_of) in twins {
        let waits = |f: &FileRow| f.held == Some(HeldBack::NotShared);
        let row = get(tx, &stays)?;
        if waits(&row) && !waits(&get(tx, &twin)?) {
            let_go(tx, &row, &project)?;
        }
        tx.execute(
            "UPDATE project_files SET disk = 'gone', disk_sha256 = NULL, disk_size = NULL,
               disk_mtime_ns = NULL, held = NULL, answer = NULL, presence = NULL, sync = 'synced',
               plan_of_session = NULL
             WHERE id = ?1",
            [&twin],
        )?;
        tx.execute(
            "UPDATE project_files SET plan_of_session = coalesce(plan_of_session, ?2)
             WHERE id = ?1",
            params![stays, plan_of],
        )?;
        crate::session_links::move_plan(tx, &twin, &stays)?;
    }
    Ok(())
}

/// The end of leaving a team (plan 07, 3.2): refused while a clean copy of a team file is still
/// on disk; then the rows of the team's files that are gone from disk are deleted, and the rest
/// (personal files, edits never sent) become files of this machine.
pub(crate) fn left_cleared(tx: &Transaction<'_>, project: &str) -> Result<()> {
    let left: Option<String> = tx
        .query_row(
            "SELECT path FROM project_files WHERE project_id = ?1 AND personal = 0
               AND disk = 'present' AND sync = 'synced' LIMIT 1",
            [project],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(path) = left {
        return Err(Refusal::with_message(
            Code::WrongState,
            format!("A copy of the team's {path} is still in the folder."),
        )
        .into());
    }
    // A team file gone from disk has nothing left to send once the project is left: a clean
    // copy the core removed, or a delete never sent. Only while the project is being left.
    tx.execute(
        "DELETE FROM project_files WHERE project_id = ?1 AND personal = 0 AND disk = 'gone'
           AND write_id IS NULL
           AND EXISTS (SELECT 1 FROM projects WHERE id = ?1 AND home = ?2)",
        params![project, rules::repository::Home::Leaving.as_str()],
    )?;
    forget_server(tx, project)?;
    // The project is only on this machine: nothing in it waits for a yes of its own any more.
    share_waiting(tx, project)?;
    Ok(())
}

/// [`Store::share_waiting`], inside a write.
fn share_waiting(tx: &Transaction<'_>, project: &str) -> Result<usize> {
    let p = crate::projects::get(tx, project)?;
    tx.execute(
        "DELETE FROM waiting_contents WHERE project_id = ?1",
        [project],
    )?;
    let waiting = query(
        tx,
        "f.project_id = ?1 AND f.held = 'not_shared' ORDER BY f.path, f.id",
        [project],
    )?;
    for row in &waiting {
        let_go(tx, row, &p)?;
    }
    Ok(waiting.len())
}

impl Store {
    /// Every file of a project, by path.
    pub fn files(&mut self, project: &str) -> Result<Vec<FileRow>> {
        self.read(Millis::ZERO, |tx| {
            query(tx, "f.project_id = ?1 ORDER BY f.path, f.id", [project])
        })
    }

    /// One file.
    pub fn file(&mut self, id: &str) -> Result<FileRow> {
        self.read(Millis::ZERO, |tx| get(tx, id))
    }

    /// The file at a path: exactly this path first, else one on disk that differs only by
    /// letter case.
    pub fn file_at(&mut self, project: &str, path: &str) -> Result<Option<FileRow>> {
        self.read(Millis::ZERO, |tx| at_path(tx, project, path))
    }

    /// New content found on disk, written by a tool or saved as a plan, or that the file is gone
    /// (`SyncMove::Changed`), with its version row, in one transaction. `seen` must be the
    /// content the row says is on disk, else `stale`: two writers. Content over 1 MiB, a name
    /// that fails `check_path` or differs only by letter case from another file, and any file
    /// of a read-only project are held back at once.
    pub fn record_change(&mut self, change: &DiskChange, now: Millis) -> Result<FileRow> {
        self.write(now, |tx| record_change(tx, change, now))
    }

    /// [`Store::record_change`] of what a scan found: somebody saved a file without a word of which
    /// version it replaces. Where the team has a big file that isn't here and never was, they didn't
    /// see that one. So the save goes on nothing of the team's, and the server keeps both, as it does
    /// with a small file that has not arrived yet.
    pub fn record_found(&mut self, change: &DiskChange, now: Millis) -> Result<FileRow> {
        self.write(now, |tx| record_found(tx, change, now))
    }

    /// Holds a pending file back (a secret, found by the core). A write in flight is finished
    /// first: the file must have none.
    pub fn hold(&mut self, id: &str, why: HeldBack) -> Result<FileRow> {
        self.write(Millis::ZERO, |tx| {
            let r = get(tx, id)?;
            if r.held == Some(why) {
                return Ok(r);
            }
            if r.write_id.is_some() {
                return Err(Refusal::with_message(
                    Code::WrongState,
                    "A write of this file is on its way. Hold it once the team answers.",
                )
                .into());
            }
            hold_row(tx, &r, why)?;
            get(tx, id)
        })
    }

    /// A person shares `project`, a project of a team: what waits for their yes in it
    /// ([`HeldBack::NotShared`]) goes, and what is new in it goes by itself from now on
    /// ([`rules::project::Sending::ByItself`]). Returns how many files waited.
    pub fn share_waiting(&mut self, project: &str) -> Result<usize> {
        self.write(Millis::ZERO, |tx| {
            crate::sending::shared(tx, project)?;
            share_waiting(tx, project)
        })
    }

    /// rondun itself is about to give `contents` (size and SHA-256; none for one that wasn't read)
    /// a place in the folder of `project`: that of the file at `path`, or one beside it under a new
    /// name. `was`: what they were made from, where that is known. When the file, or what they
    /// were made from, waits for a person's yes ([`HeldBack::NotShared`]), they wait too, under
    /// whatever name the next scan finds them. So this is asked before they are in the folder.
    pub fn wait_along(
        &mut self,
        project: &str,
        path: &str,
        was: Option<&str>,
        contents: &[(i64, Option<&str>)],
    ) -> Result<()> {
        // Then no lock is waited for.
        if !self.read(Millis::ZERO, |tx| something_waits(tx, project))? {
            return Ok(());
        }
        self.write(Millis::ZERO, |tx| {
            wait_along(tx, project, path, was, contents)
        })
    }

    /// The files of `project` on disk, by id, that wait for a person's yes ([`HeldBack::NotShared`]):
    /// what takes the place of their content waits too. `None`: nothing of the project waits,
    /// neither a file nor a content.
    pub fn waiting_files(&mut self, project: &str) -> Result<Option<HashSet<String>>> {
        self.read(Millis::ZERO, |tx| {
            if !something_waits(tx, project)? {
                return Ok(None);
            }
            let mut waiting = HashSet::new();
            for row in query(tx, "f.project_id = ?1 AND f.disk = 'present'", [project])? {
                if waits_in_place_of(tx, &row)? {
                    waiting.insert(row.id);
                }
            }
            Ok(Some(waiting))
        })
    }

    /// Whether this content of `project` (its SHA-256: none for one that wasn't read) waits for a
    /// person's yes, whatever file it is in.
    pub fn content_waits(
        &mut self,
        project: &str,
        size: i64,
        sha256: Option<&str>,
    ) -> Result<bool> {
        self.read(Millis::ZERO, |tx| {
            content_waits(tx, project, Some(size), sha256)
        })
    }

    /// The write to send for a pending file. A write already claimed is returned as it is,
    /// byte for byte, until the server answers; else this one is claimed with what is on disk
    /// now, based on the base version. `None` when there is nothing to send.
    pub fn claim_write(&mut self, id: &str, new_write_id: &str) -> Result<Option<PendingWrite>> {
        self.write(Millis::ZERO, |tx| claim_write(tx, id, new_write_id))
    }

    /// The server's answer to a write in flight. `mv` names what the server said: `Accepted`
    /// with [`WriteAnswer::Stored`] or `Created`, `Stale` or `Refused` with [`WriteAnswer::Refused`].
    /// Whether the disk still holds what was sent is decided here, under the lock, not by the
    /// caller. A write id no row holds any more is `not_found`, and changes nothing.
    pub fn settle_write(
        &mut self,
        write_id: &str,
        mv: SyncMove,
        answer: &WriteAnswer,
    ) -> Result<FileRow> {
        self.write(Millis::ZERO, |tx| settle_write(tx, write_id, mv, answer))
    }

    /// A file the team changed (from `project_changes`): the newest version this machine knows
    /// of moves up, and the answer says what the core does next.
    ///
    /// A file whose newest version is in the bucket gets its presence here: a file on disk is
    /// `here`, and its newer version is fetched as any file's; one that never was is `coming`
    /// when this machine fetches it by itself (`rules::project_presence::fetches_by_itself`,
    /// never in a `sandbox`), else `not_here`, and nothing is put in the folder for it.
    pub fn record_head(
        &mut self,
        project: &str,
        view: &ProjectFileView,
        sandbox: bool,
    ) -> Result<HeadSeen> {
        self.write(Millis::ZERO, |tx| {
            record_head(tx, project, view, sandbox, None)
        })
    }

    /// [`Store::record_head`], after [`HeadSeen::MaybeThis`]: the team has no file with the id
    /// `unknown`, the one here at the path of `view`.
    pub fn record_head_of(
        &mut self,
        project: &str,
        view: &ProjectFileView,
        sandbox: bool,
        unknown: &str,
    ) -> Result<HeadSeen> {
        self.write(Millis::ZERO, |tx| {
            record_head(tx, project, view, sandbox, Some(unknown))
        })
    }

    /// After [`HeadSeen::Earlier`] of the file `asked`, whose versions at the team are `its`: the row
    /// counts as the team does from then on ([`FileRow::based_on`]), and the answer is as
    /// [`Store::record_head`]'s. When nothing says how, it stays as it is.
    ///
    /// A clean file on disk that is based on none of them has another file's text, and the team has
    /// one version. The row then says that nothing of it is here, so that it is fetched, and the
    /// caller takes the text out of the folder after this. But a big file that isn't here counts as
    /// the team's newest, and a text still found at its path would go over that one: such a text is
    /// an edit instead. Edits stay, and go on nothing of the team's: the server keeps both.
    ///
    /// Only the row that the team was asked about moves: `stale` when it changed since, or has a
    /// write on its way.
    pub fn count_again(
        &mut self,
        asked: &FileRow,
        its: &ProjectFileVersions,
        sandbox: bool,
        now: Millis,
    ) -> Result<HeadSeen> {
        self.write(now, |tx| count_again(tx, asked, its, sandbox))
    }

    /// The team answered that it has no file of the row `asked`, though no list said that it was
    /// deleted: its person was out of the team for longer than it keeps their files, or the row was
    /// made by a rondun before 0.2.21 under an id that the team never had. What is here stays as it
    /// is, and nothing newer is waited for. A conflict (`sync`) ends as with a file that the team
    /// deleted. `stale` when the row changed since it was read.
    pub fn team_has_none(&mut self, asked: &FileRow) -> Result<()> {
        self.write(Millis::ZERO, |tx| match asked.sync {
            FileSync::Conflict => conflict_is_gone(tx, asked),
            _ => head_is_gone(tx, asked).map(|_| ()),
        })
    }

    /// The team's `version` is now on disk (`sha256`, `on_disk`), or the file was removed
    /// (both `None`). Only a clean file moves: `WHERE` the disk is still its base. `session`:
    /// the agent session that wrote that version, as the server says (`FileAuthor::session`).
    pub fn pulled(
        &mut self,
        id: &str,
        version: i64,
        sha256: Option<&str>,
        on_disk: Option<&DiskStat>,
        session: Option<&str>,
        now: Millis,
    ) -> Result<FileRow> {
        self.write(now, |tx| {
            pulled(tx, id, version, sha256, on_disk, session, now)
        })
    }

    /// The saved plans of a work item in a project, newest first (plan 07, 4.5): files on disk
    /// under [`rules::project_file::PLANS_FOLDER`], not held back, that are the plan of a
    /// session that worked on the item.
    ///
    /// - A session worked on an item when it held a claim on it (`claims`), when the item was
    ///   taken over from it or by it (`takeovers`), or when the team's board copy shows it on
    ///   the item (`team_copies`: a session of another machine).
    /// - A file is a session's plan when this machine saved it so (`plan_of_session`), or when
    ///   one of its versions came from that session (`project_file_versions.session_id`, kept
    ///   for versions pulled from the team too).
    pub fn item_plans(&mut self, project: &str, item: &str) -> Result<Vec<FileRow>> {
        const WORKED: &str = "SELECT session_id FROM claims WHERE item_id = ?2
             UNION SELECT from_session FROM takeovers WHERE item_id = ?2
             UNION SELECT to_session FROM takeovers WHERE item_id = ?2
             UNION SELECT json_extract(s.value, '$.id')
               FROM team_copies t, json_each(CASE WHEN json_valid(t.board) THEN t.board
                                                  ELSE '{}' END, '$.sessions') s
               WHERE json_extract(s.value, '$.item') = ?2";
        self.read(Millis::ZERO, |tx| {
            let key: Option<String> = tx
                .query_row(
                    "SELECT number, title FROM items WHERE id = ?1",
                    [item],
                    |r| {
                        Ok(rules::project_file::plan_item_key(
                            r.get(0)?,
                            &r.get::<_, String>(1)?,
                        ))
                    },
                )
                .optional()?;
            query(
                tx,
                &format!(
                    "f.project_id = ?1 AND f.disk = 'present' AND f.held IS NULL
                     AND f.path_key LIKE ?3 ESCAPE '\\'
                     AND ((f.plan_item = ?4 AND f.plan_item_sha256 = f.disk_sha256)
                          OR f.plan_of_session IN ({WORKED})
                          OR EXISTS (SELECT 1 FROM project_file_versions v
                                     WHERE v.file_id = f.id AND v.session_id IN ({WORKED})))
                     ORDER BY {NEWEST} DESC, f.path"
                ),
                params![
                    project,
                    item,
                    like_prefix(rules::project_file::PLANS_FOLDER),
                    key
                ],
            )
        })
    }

    /// The saved plans of a project whose item hasn't been read from their content on disk:
    /// new, changed, or kept from before the item was read at all.
    pub fn plans_to_read(&mut self, project: &str) -> Result<Vec<FileRow>> {
        self.read(Millis::ZERO, |tx| {
            query(
                tx,
                "f.project_id = ?1 AND f.disk = 'present' AND f.disk_sha256 IS NOT NULL
                 AND f.path_key LIKE ?2 ESCAPE '\\'
                 AND f.plan_item_sha256 IS NOT f.disk_sha256
                 ORDER BY f.path",
                params![project, like_prefix(rules::project_file::PLANS_FOLDER)],
            )
        })
    }

    /// The item a plan file names, read from `sha256` (`None`: it names none). Kept only while
    /// that is still the content on disk: `WHERE disk_sha256 = sha256`. False when it isn't.
    pub fn note_plan_item(&mut self, file: &str, sha256: &str, item: Option<&str>) -> Result<bool> {
        self.write(Millis::ZERO, |tx| {
            let changed = tx.execute(
                "UPDATE project_files SET plan_item = ?3, plan_item_sha256 = ?2
                 WHERE id = ?1 AND disk_sha256 = ?2",
                params![file, sha256, item],
            )?;
            Ok(changed == 1)
        })
    }

    /// The files of a project an agent is pointed to, changed last first: on disk, not held
    /// back, by the time of their newest version. At most `limit`.
    pub fn recent_files(&mut self, project: &str, limit: usize) -> Result<Vec<FileRow>> {
        self.read(Millis::ZERO, |tx| {
            query(
                tx,
                &format!(
                    "f.project_id = ?1 AND f.disk = 'present' AND f.held IS NULL
                     ORDER BY {NEWEST} DESC, f.path LIMIT ?2"
                ),
                params![project, limit as i64],
            )
        })
    }

    /// Both files of a conflict are in place (plan 07, 3.7): the copy holds the bytes that were
    /// sent, and the original holds the team's head (`disk_is_what_was_sent`) or the person's
    /// newer edit, which goes again on its old base. Safe to repeat.
    pub fn conflict_placed(
        &mut self,
        id: &str,
        copy: &ProjectFileView,
        disk_is_what_was_sent: bool,
    ) -> Result<FileRow> {
        self.write(Millis::ZERO, |tx| {
            conflict_placed(tx, id, copy, disk_is_what_was_sent, None)
        })
    }

    /// [`Store::conflict_placed`] for a big file: its copy is the file moved to the copy's path
    /// (or, when the file was edited again, only in the bucket), and the original is the team's
    /// newest put in place, or not on disk when that is in the bucket (`BigPlaced`).
    pub fn big_conflict_placed(
        &mut self,
        id: &str,
        copy: &ProjectFileView,
        disk_is_what_was_sent: bool,
        big: BigPlaced,
    ) -> Result<FileRow> {
        self.write(Millis::ZERO, |tx| {
            conflict_placed(tx, id, copy, disk_is_what_was_sent, Some(big))
        })
    }

    /// The file under a new id, with no team version: the team has no file of the old id (404
    /// `not_found`), or a file of this machine takes the id the team has for its path. Its
    /// history stays.
    pub fn reissue_file(&mut self, id: &str, new_id: &str) -> Result<FileRow> {
        self.write(Millis::ZERO, |tx| reissue_file(tx, id, new_id))
    }

    /// Files refused `quota_full` wait to be sent again (`SyncMove::QuotaEnded`): their refusal
    /// was the project's full storage, not the file. Each moves only while it is still refused
    /// for that, decided in the statement. Returns how many.
    pub fn rearm_quota_refused(&mut self, project: &str) -> Result<usize> {
        self.write(Millis::ZERO, |tx| rearm_quota_refused(tx, project, false))
    }

    /// The project's `quota_full` stop is over (a write was stored, or the person freed space):
    /// the stop is cleared, only if it is still `quota_full`, and the files it refused wait to
    /// be sent again, in one transaction. Returns how many files.
    pub fn end_quota_stop(&mut self, project: &str) -> Result<usize> {
        self.write(Millis::ZERO, |tx| {
            tx.execute(
                "UPDATE projects SET stopped = NULL
                 WHERE id = ?1 AND json_extract(stopped, '$.code') = 'quota_full'",
                [project],
            )?;
            rearm_quota_refused(tx, project, false)
        })
    }

    /// The team server deleted for good what it held of `file` at this person's word: the whole
    /// file (`whole`, a deleted file deleted permanently) or every version but the newest. This
    /// machine forgets them too, so its local history can't bring back what was deleted to free
    /// space: every version of the file's local history goes but the contents the file still
    /// stands on (on disk, being sent, its base, the team's newest), and a file deleted, gone
    /// from disk and with nothing to send goes whole. Returns the SHA-256 of each content
    /// nothing points to any more, whose blob the core deletes.
    pub fn forget_purged(&mut self, file: &str, whole: bool) -> Result<Vec<String>> {
        self.write(Millis::ZERO, |tx| {
            let Some(r) = query(tx, "f.id = ?1", [file])?.into_iter().next() else {
                return Ok(Vec::new());
            };
            forget_purged(tx, &r, whole)
        })
    }

    /// Every deleted file of `project` was deleted for good on the team server (`empty_deleted`,
    /// whose answer names none): each file of this machine that is deleted, gone from disk and
    /// has nothing to send is forgotten as by [`Store::forget_purged`]. A file deleted since the
    /// person read the list may still be restorable on the server: only this machine's history
    /// of it goes. Returns the contents nothing points to any more.
    pub fn forget_deleted(&mut self, project: &str) -> Result<Vec<String>> {
        self.write(Millis::ZERO, |tx| {
            let rows = query(
                tx,
                "f.project_id = ?1 AND f.disk = 'gone' AND f.sync = 'synced'
                 AND f.write_id IS NULL AND f.head_deleted = 1",
                [project],
            )?;
            let mut freed = Vec::new();
            for r in rows {
                freed.extend(forget_purged(tx, &r, true)?);
            }
            freed.sort();
            freed.dedup();
            Ok(freed)
        })
    }

    /// A file never sent moves to another path (the core moved it on disk), because the team
    /// took its path. A file the team has keeps its path for life: `wrong_state`.
    pub fn move_aside(&mut self, id: &str, new_path: &str) -> Result<FileRow> {
        check_path(new_path)?;
        self.write(Millis::ZERO, |tx| {
            let r = get(tx, id)?;
            if r.base_version != 0 || r.write_id.is_some() {
                return Err(Refusal::with_message(
                    Code::WrongState,
                    "The team has this file: its path doesn't change.",
                )
                .into());
            }
            if visibility(new_path) != visibility(&r.path) {
                return Err(bad("Moving aside keeps who sees the file."));
            }
            tx.execute(
                "UPDATE project_files SET path = ?2, path_key = ?3 WHERE id = ?1 AND base_version = 0",
                params![id, new_path, path_key(new_path)],
            )?;
            get(tx, id)
        })
    }

    /// This machine's history of a file, newest first.
    pub fn versions(&mut self, id: &str) -> Result<Vec<VersionRow>> {
        self.read(Millis::ZERO, |tx| {
            get(tx, id)?;
            let mut stmt = tx.prepare_cached(
                "SELECT n, kind, sha256, size, executable, at, made_by, session_id, server_version
                 FROM project_file_versions WHERE file_id = ?1 ORDER BY n DESC",
            )?;
            let mut rows = stmt.query([id])?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                out.push(VersionRow {
                    n: r.get(0)?,
                    kind: word(&r.get::<_, String>(1)?)?,
                    sha256: r.get(2)?,
                    size: r.get(3)?,
                    executable: r.get::<_, i64>(4)? == 1,
                    at: Millis(r.get(5)?),
                    made_by: word(&r.get::<_, String>(6)?)?,
                    session_id: r.get(7)?,
                    server_version: r.get(8)?,
                });
            }
            Ok(out)
        })
    }

    /// The file that is this session's saved plan, if there is one.
    pub fn session_plan_file(&mut self, session: &str) -> Result<Option<FileRow>> {
        self.read(Millis::ZERO, |tx| {
            Ok(query(tx, "f.plan_of_session = ?1", [session])?
                .into_iter()
                .next())
        })
    }

    /// The saved plans of the sessions this conversation had before the tool closed it and
    /// opened it again.
    pub fn earlier_plan_files(&mut self, session: &str) -> Result<Vec<FileRow>> {
        self.read(Millis::ZERO, |tx| {
            let earlier = format!(
                "f.plan_of_session IN (SELECT t.id FROM sessions s JOIN sessions t ON {}
                   AND t.generation < s.generation WHERE s.id = ?1)",
                crate::session_links::same("t", "s")
            );
            query(tx, &earlier, [session])
        })
    }

    /// Makes `file` this session's saved plan. A session has one: another file that was its
    /// plan stops being it.
    pub fn set_session_plan_file(&mut self, session: &str, file: &str) -> Result<()> {
        self.write(Millis::ZERO, |tx| {
            get(tx, file)?;
            tx.execute(
                "UPDATE project_files SET plan_of_session = NULL
                 WHERE plan_of_session = ?1 AND id <> ?2",
                params![session, file],
            )?;
            tx.execute(
                "UPDATE project_files SET plan_of_session = ?1 WHERE id = ?2",
                params![session, file],
            )?;
            Ok(())
        })
    }

    /// Removes history past its time (plan 07, 5.8): a version that is neither among its file's
    /// newest 20 nor younger than 90 days, and a file gone from disk 30 days ago with nothing to
    /// send. Returns the SHA-256 of each content nothing points to any more, whose blob the core
    /// may delete; a content still on disk, a base, or a write in flight is never returned.
    pub fn prune_file_history(&mut self, now: Millis) -> Result<Vec<String>> {
        self.write(now, |tx| {
            let mut freed: Vec<String> = Vec::new();
            let old: Vec<(String, i64, Option<String>, i64, i64)> = {
                let mut stmt = tx.prepare_cached(
                    "SELECT v.file_id, v.n, v.sha256, v.at,
                       (SELECT max(n) FROM project_file_versions m WHERE m.file_id = v.file_id)
                     FROM project_file_versions v",
                )?;
                stmt.query_map([], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                })?
                .collect::<rusqlite::Result<_>>()?
            };
            for (file, n, sha, at, newest) in old {
                if among_newest(n, newest) || within_keep(Millis(at), now) {
                    continue;
                }
                tx.execute(
                    "DELETE FROM project_file_versions WHERE file_id = ?1 AND n = ?2",
                    params![file, n],
                )?;
                freed.extend(sha);
            }
            let gone_before = now - rules::project_file::DELETED_KEEP;
            {
                let mut stmt = tx.prepare_cached(
                    "SELECT v.sha256 FROM project_file_versions v JOIN project_files f
                       ON f.id = v.file_id
                     WHERE f.disk = 'gone' AND f.sync = 'synced' AND f.write_id IS NULL
                       AND (f.head_deleted = 1 OR f.head_version = 0)
                       AND f.changed_at <= ?1 AND v.sha256 IS NOT NULL",
                )?;
                let shas: Vec<String> = stmt
                    .query_map([gone_before.0], |r| r.get(0))?
                    .collect::<rusqlite::Result<_>>()?;
                freed.extend(shas);
            }
            tx.execute(
                "DELETE FROM project_files WHERE disk = 'gone' AND sync = 'synced'
                   AND write_id IS NULL AND (head_deleted = 1 OR head_version = 0)
                   AND changed_at <= ?1",
                [gone_before.0],
            )?;
            freed.sort();
            freed.dedup();
            let mut out = Vec::new();
            for sha in freed {
                let used: bool = tx.query_row(
                    "SELECT EXISTS (SELECT 1 FROM project_file_versions WHERE sha256 = ?1)
                       OR EXISTS (SELECT 1 FROM project_files WHERE disk_sha256 = ?1
                                  OR base_sha256 = ?1 OR write_sha256 = ?1
                                  OR head_sha256 = ?1)",
                    [&sha],
                    |r| r.get(0),
                )?;
                if !used {
                    out.push(sha);
                }
            }
            Ok(out)
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::test_support::{T0, repo, store};
    use rules::project_file::{FileSync, HeldBack};

    fn free(_: &str) -> bool {
        false
    }

    /// A project of a team, with no files.
    fn team_project(s: &mut Store) -> String {
        let r = repo(s);
        let p = s.ensure_project(&r.id, &free, "proj-1", T0).unwrap();
        s.project_home(
            &p.id,
            rules::project::ProjectHomeMove::Share,
            Some("team-1"),
        )
        .unwrap();
        s.conn()
            .execute("UPDATE projects SET home = 'team' WHERE id = ?1", [&p.id])
            .unwrap();
        p.id
    }

    fn stat(sha: &str) -> DiskStat {
        DiskStat {
            sha256: Some(sha.into()),
            size: 3,
            mtime_ns: 1,
            executable: false,
        }
    }

    fn change(project: &str, path: &str, seen: Option<&str>, sha: Option<&str>) -> DiskChange {
        DiskChange {
            project: project.into(),
            path: path.into(),
            new_id: format!("file-{path}"),
            content: sha.map(stat),
            seen: seen.map(str::to_owned),
            made_by: VersionSource::Folder,
            session: None,
        }
    }

    /// The contract's example of a live file, as the server would answer.
    pub(crate) fn view(id: &str, path: &str, version: i64, sha: Option<&str>) -> ProjectFileView {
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
        v.sha256 = sha.map(str::to_owned);
        v.size = sha.map(|_| 3);
        if sha.is_none() {
            v.kind = VersionKind::Delete.into();
        }
        v
    }

    pub(crate) fn accepted(s: &mut Store, write: &str, view: &ProjectFileView) -> Result<FileRow> {
        s.settle_write(
            write,
            SyncMove::Accepted {
                disk_is_what_was_sent: true,
            },
            &WriteAnswer::Stored(view.clone()),
        )
    }

    #[test]
    fn the_checks_of_the_file_tables_list_the_words_of_rules() {
        use rules::project::{FolderState, Follow, ShortcutState};
        let s = store();
        let sql = |table: &str| -> String {
            s.conn()
                .query_row(
                    "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = ?1",
                    [table],
                    |r| r.get(0),
                )
                .unwrap()
        };
        let lists: Vec<(&str, Vec<&str>)> = vec![
            ("projects", Home::ALL.iter().map(|w| w.as_str()).collect()),
            ("projects", Follow::ALL.iter().map(|w| w.as_str()).collect()),
            (
                "projects",
                FolderState::ALL.iter().map(|w| w.as_str()).collect(),
            ),
            (
                "project_shortcuts",
                ShortcutState::ALL.iter().map(|w| w.as_str()).collect(),
            ),
            (
                "project_files",
                FileSync::ALL.iter().map(|w| w.as_str()).collect(),
            ),
            (
                "project_files",
                HeldBack::ALL.iter().map(|w| w.as_str()).collect(),
            ),
            (
                "project_file_versions",
                VersionKind::ALL.iter().map(|w| w.as_str()).collect(),
            ),
            (
                "project_file_versions",
                VersionSource::ALL.iter().map(|w| w.as_str()).collect(),
            ),
        ];
        for (table, words) in lists {
            let text = sql(table);
            for w in words {
                assert!(text.contains(&format!("'{w}'")), "{table} lists {w}");
            }
        }
        // And a word outside the list is refused.
        let p = s.conn().execute(
            "INSERT INTO projects (id, name, folder, follow) VALUES ('p', 'n', 'f', 'maybe')",
            [],
        );
        assert!(p.is_err());
    }

    use rules::repository::Home;

    #[test]
    fn a_synced_row_whose_disk_differs_from_its_base_cant_be_stored() {
        let mut s = store();
        let p = team_project(&mut s);
        let ok = |sha: &str| {
            format!(
                "INSERT INTO project_files (id, project_id, path, path_key, personal, disk,
                   disk_sha256, base_version, base_sha256, head_version, head_sha256, sync,
                   changed_at)
                 VALUES ('f-{sha}', '{p}', '{sha}.md', '{sha}.md', 0, 'present', '{sha}', 1, 'aa',
                   1, 'aa', 'synced', 0)"
            )
        };
        assert!(s.conn().execute(&ok("aa"), []).is_ok());
        let err = s.conn().execute(&ok("bb"), []).unwrap_err().to_string();
        assert!(err.contains("CHECK"), "{err}");
        // Gone and synced only against a delete: a live base would be a removal nobody sends.
        let gone = |base_deleted: i64, sha: &str| {
            format!(
                "INSERT INTO project_files (id, project_id, path, path_key, personal, disk,
                   base_version, base_sha256, base_deleted, head_version, head_deleted,
                   head_sha256, sync, changed_at)
                 VALUES ('g-{base_deleted}', '{p}', 'g{base_deleted}.md', 'g{base_deleted}.md',
                   0, 'gone', 2, {sha}, {base_deleted}, 3, 0, 'cc', 'synced', 0)"
            )
        };
        assert!(s.conn().execute(&gone(1, "NULL"), []).is_ok());
        let err = s
            .conn()
            .execute(&gone(0, "'aa'"), [])
            .unwrap_err()
            .to_string();
        assert!(err.contains("CHECK"), "{err}");
    }

    #[test]
    fn a_change_recorded_against_an_old_seen_content_is_stale() {
        let mut s = store();
        let p = team_project(&mut s);
        s.record_change(&change(&p, "a.md", None, Some("aa")), T0)
            .unwrap();
        s.record_change(&change(&p, "a.md", Some("aa"), Some("bb")), T0)
            .unwrap();
        // A second writer that read `aa` too.
        let err = s
            .record_change(&change(&p, "a.md", Some("aa"), Some("cc")), T0)
            .unwrap_err();
        assert!(matches!(err, StoreError::Refused(r) if r.code == Code::Stale));
        let f = s.file_at(&p, "a.md").unwrap().unwrap();
        assert_eq!(f.disk_sha256.as_deref(), Some("bb"));
        assert_eq!(s.versions(&f.id).unwrap().len(), 2);
        // A first writer for a path that has a file is stale too.
        let err = s
            .record_change(&change(&p, "a.md", None, Some("dd")), T0)
            .unwrap_err();
        assert!(matches!(err, StoreError::Refused(r) if r.code == Code::Stale));
    }

    #[test]
    fn a_write_is_claimed_once_and_a_second_claim_gets_the_first() {
        let mut s = store();
        let p = team_project(&mut s);
        let f = s
            .record_change(&change(&p, "a.md", None, Some("aa")), T0)
            .unwrap();
        let first = s.claim_write(&f.id, "w-1").unwrap().unwrap();
        // The file changes again before the server answers: the resend is still byte for byte
        // the first write.
        s.record_change(&change(&p, "a.md", Some("aa"), Some("bb")), T0)
            .unwrap();
        let second = s.claim_write(&f.id, "w-2").unwrap().unwrap();
        assert_eq!(first, second);
        assert_eq!(second.write_id, "w-1");
        assert_eq!(second.sha256.as_deref(), Some("aa"));
        assert_eq!(second.base_version, 0);
    }

    #[test]
    fn settling_a_write_twice_changes_nothing() {
        let mut s = store();
        let p = team_project(&mut s);
        let f = s
            .record_change(&change(&p, "a.md", None, Some("aa")), T0)
            .unwrap();
        s.claim_write(&f.id, "w-1").unwrap().unwrap();
        let v = view(&f.id, "a.md", 1, Some("aa"));
        let once = accepted(&mut s, "w-1", &v).unwrap();
        assert_eq!(once.sync, FileSync::Synced);
        assert_eq!(once.base_version, 1);
        assert_eq!(once.write_id, None);
        let err = accepted(&mut s, "w-1", &v).unwrap_err();
        assert!(matches!(err, StoreError::Refused(r) if r.code == Code::NotFound));
        assert_eq!(s.file(&f.id).unwrap(), once);
        assert_eq!(s.claim_write(&f.id, "w-2").unwrap(), None);
    }

    #[test]
    fn newer_content_waits_for_the_write_in_flight_and_is_based_on_its_version() {
        let mut s = store();
        let p = team_project(&mut s);
        let f = s
            .record_change(&change(&p, "a.md", None, Some("aa")), T0)
            .unwrap();
        s.claim_write(&f.id, "w-1").unwrap().unwrap();
        s.record_change(&change(&p, "a.md", Some("aa"), Some("bb")), T0)
            .unwrap();
        // The server stored `aa` as version 1; the disk has `bb`: still to send.
        let after = accepted(&mut s, "w-1", &view(&f.id, "a.md", 1, Some("aa"))).unwrap();
        assert_eq!(after.sync, FileSync::Pending);
        assert_eq!(after.base_version, 1);
        assert_eq!(after.base_sha256.as_deref(), Some("aa"));
        let next = s.claim_write(&f.id, "w-2").unwrap().unwrap();
        assert_eq!(next.write_id, "w-2");
        assert_eq!(next.sha256.as_deref(), Some("bb"));
        assert_eq!(next.base_version, 1);
        let versions = s.versions(&f.id).unwrap();
        assert_eq!(versions.last().unwrap().server_version, Some(1));
        assert_eq!(versions.first().unwrap().server_version, None);
    }

    /// A write whose answer was lost is sent again, and the server answers with the file as it
    /// is now. When a teammate wrote or deleted it meanwhile, that is not the version this
    /// write made: the base is what was sent, and the newer head is still to fetch.
    #[test]
    fn a_write_answered_again_with_a_newer_head_keeps_what_was_sent_as_its_base() {
        let mut s = store();
        let p = team_project(&mut s);
        for (path, newer) in [("a.md", Some("zz")), ("b.md", None)] {
            let f = s
                .record_change(&change(&p, path, None, Some("aa")), T0)
                .unwrap();
            let w1 = format!("w1-{path}");
            s.claim_write(&f.id, &w1).unwrap().unwrap();
            accepted(&mut s, &w1, &view(&f.id, path, 1, Some("aa"))).unwrap();
            // An edit, sent as version 2. The answer is lost; a teammate makes version 3.
            s.record_change(&change(&p, path, Some("aa"), Some("bb")), T0)
                .unwrap();
            let w2 = format!("w2-{path}");
            let sent = s.claim_write(&f.id, &w2).unwrap().unwrap();
            assert_eq!((sent.base_version, sent.sha256.as_deref()), (1, Some("bb")));
            let after = accepted(&mut s, &w2, &view(&f.id, path, 3, newer)).unwrap();
            assert_eq!(after.sync, FileSync::Synced, "{path}");
            assert_eq!(after.base_version, 2, "{path}");
            assert_eq!(after.base_sha256.as_deref(), Some("bb"), "{path}");
            assert!(!after.base_deleted, "{path}");
            assert_eq!(after.head_version, 3, "{path}");
            assert_eq!(after.head_deleted, newer.is_none(), "{path}");
            // The teammate's version is what the fetch does next.
            let todo = s
                .record_head(&p, &view(&f.id, path, 3, newer), false)
                .unwrap();
            match newer {
                Some(_) => assert!(matches!(todo, HeadSeen::Fetch(_)), "{todo:?}"),
                None => assert!(matches!(todo, HeadSeen::Remove(_)), "{todo:?}"),
            }
        }
    }

    /// Two files whose names differ only in their case, on a disk that has both. The second waits
    /// for another name, and is edited, or put back, as any other file.
    #[test]
    fn a_second_file_of_a_name_is_edited_and_put_back() {
        let mut s = store();
        let p = team_project(&mut s);
        let bad_name = (FileSync::HeldBack, Some(HeldBack::BadName));
        let mut save = |path: &str, seen: Option<&str>, sha: Option<&str>| {
            let f = s
                .record_change(&change(&p, path, seen, sha), T0)
                .unwrap_or_else(|e| panic!("{path} {seen:?} {sha:?}: {e}"));
            assert_eq!(f.disk_sha256.as_deref(), sha);
            (f.sync, f.held)
        };
        save("plan.md", None, Some("aa"));
        assert_eq!(save("Plan.md", None, Some("bb")), bad_name);
        assert_eq!(save("Plan.md", Some("bb"), Some("cc")), bad_name);
        // The first goes, so the name is the second's from its next edit on.
        save("plan.md", Some("aa"), None);
        assert_eq!(
            save("Plan.md", Some("cc"), Some("dd")),
            (FileSync::Pending, None)
        );
        assert_eq!(save("plan.md", None, Some("ee")), bad_name);
    }

    /// The project `p` of this machine with these files, and then the team has it: what is in them
    /// waits for a person's yes.
    fn waiting(files: &[(&str, &str)]) -> Store {
        let mut s = store();
        s.create_project("p", "app", "app").unwrap();
        for (path, sha) in files {
            s.record_change(&sized("p", path, None, sha), T0).unwrap();
        }
        let project = serde_json::from_value(serde_json::json!({
            "id": "p", "team": "team-1", "name": "app", "state": "active", "seq": 1,
            "live_files": 0, "stored_bytes": 0, "max_files": 100, "max_bytes": 1000,
            "repositories": [], "created_at": 0, "actions": [],
        }))
        .unwrap();
        assert!(s.back_in_team(&project).unwrap());
        s
    }

    /// [`change`], where the content `empty` has no bytes.
    fn sized(project: &str, path: &str, seen: Option<&str>, sha: &str) -> DiskChange {
        let mut c = change(project, path, seen, Some(sha));
        c.content.as_mut().unwrap().size = if sha == "empty" { 0 } else { 3 };
        c
    }

    /// `path` of the project `p` holds `sha` now, and what becomes of it.
    fn save(s: &mut Store, path: &str, sha: &str) -> (FileSync, Option<HeldBack>) {
        let was = s.file_at("p", path).unwrap();
        let seen = was.and_then(|f| f.disk_sha256);
        let f = s
            .record_change(&sized("p", path, seen.as_deref(), sha), T0)
            .unwrap();
        (f.sync, f.held)
    }

    const WAITS: (FileSync, Option<HeldBack>) = (FileSync::HeldBack, Some(HeldBack::NotShared));
    const TO_SEND: (FileSync, Option<HeldBack>) = (FileSync::Pending, None);

    /// Any new file is empty at first, and an empty one tells nobody anything. So it never makes a
    /// new file wait. A file that waits goes on waiting while a program empties it to write it anew.
    #[test]
    fn an_empty_file_that_waits_makes_no_new_one_wait() {
        let mut s = waiting(&[("keep.md", "empty"), ("notes.md", "aa")]);
        assert_eq!(save(&mut s, "new.md", "empty"), TO_SEND);
        assert_eq!(save(&mut s, "new.md", "bb"), TO_SEND);
        assert_eq!(save(&mut s, "notes.md", "empty"), WAITS);
        assert_eq!(save(&mut s, "new-too.md", "empty"), TO_SEND);
        assert_eq!(save(&mut s, "notes.md", "a2"), WAITS);
        assert_eq!(save(&mut s, "keep.md", "k1"), WAITS);
        for (path, sha) in [("copy.md", "a2"), ("copy-too.md", "k1")] {
            assert_eq!(save(&mut s, path, sha), WAITS, "{path}");
        }
    }

    /// What waits is copied over a file of the team by mistake, and the person puts the file back:
    /// it is the team's again, so what the team saves in it comes here, and what is saved here goes
    /// there.
    #[test]
    fn a_file_put_back_to_what_the_team_has_waits_no_more() {
        let mut s = waiting(&[("x.md", "xx")]);
        for (id, path, sha) in [("f-1", "one.md", "t1"), ("f-2", "two.md", "t2")] {
            s.record_head("p", &view(id, path, 1, Some(sha)), false)
                .unwrap();
            s.pulled(id, 1, Some(sha), Some(&stat(sha)), None, T0)
                .unwrap();
        }
        let sent = |s: &mut Store, path: &str, sha: &str, n: i64| {
            let id = s.file_at("p", path).unwrap().unwrap().id;
            let write = format!("w-{path}-{n}");
            let claimed = s.claim_write(&id, &write).unwrap().expect("a write");
            assert_eq!(claimed.sha256.as_deref(), Some(sha));
            let f = accepted(s, &write, &view(&id, path, n, Some(sha))).unwrap();
            assert_eq!((f.sync, f.held), (FileSync::Synced, None));
        };
        let nothing_to_send = |s: &mut Store, id: &str| {
            assert_eq!(s.claim_write(id, "w-none").unwrap(), None);
            let f = s.file(id).unwrap();
            assert_eq!((f.sync, f.held), (FileSync::Synced, None));
        };
        assert_eq!(save(&mut s, "one.md", "xx"), WAITS);
        assert_eq!(save(&mut s, "one.md", "t1"), TO_SEND);
        nothing_to_send(&mut s, "f-1");
        assert_eq!(save(&mut s, "one.md", "t3"), TO_SEND);
        sent(&mut s, "one.md", "t3", 2);
        // Only its run bit is another one: that is sent.
        let mut runs = change("p", "one.md", Some("t3"), Some("t3"));
        runs.content.as_mut().unwrap().executable = true;
        s.record_change(&runs, T0).unwrap();
        sent(&mut s, "one.md", "t3", 3);
        // The team saved the file meanwhile: what it had before is no news for it either, and its
        // new version comes.
        assert_eq!(save(&mut s, "two.md", "xx"), WAITS);
        let newer = view("f-2", "two.md", 2, Some("t4"));
        s.record_head("p", &newer, false).unwrap();
        assert_eq!(save(&mut s, "two.md", "t2"), TO_SEND);
        nothing_to_send(&mut s, "f-2");
        let seen = s.record_head("p", &newer, false).unwrap();
        assert!(matches!(seen, HeadSeen::Fetch(_)), "{seen:?}");
        // That content never waited, and what waited still does.
        assert_eq!(save(&mut s, "copy.md", "t2"), TO_SEND);
        assert_eq!(save(&mut s, "x-copy.md", "xx"), WAITS);
        // One that the team never had goes on waiting, whatever is in it. What the team has too
        // needs no yes elsewhere.
        for sha in ["t3", "x2"] {
            assert_eq!(save(&mut s, "x.md", sha), WAITS, "{sha}");
        }
        assert_eq!(save(&mut s, "t3-copy.md", "t3"), TO_SEND);
        assert_eq!(save(&mut s, "x2-copy.md", "x2"), WAITS);
    }

    /// rondun gives a content another name: in the place of a file that waits, beside it, or made
    /// from what waits. The content waits then, before any scan saw it.
    #[test]
    fn what_rondun_puts_beside_a_file_that_waits_waits_too() {
        let mut s = waiting(&[("x.md", "xx"), ("gone.md", "gg"), ("TWIN.md", "nn")]);
        let mut along = |path: &str, was: Option<&str>, sha: &str| {
            let contents = [(3, Some(sha)), (0, Some("empty"))];
            s.wait_along("p", path, was, &contents).unwrap();
            let kept = format!("{path} (conflict {sha}).md");
            let is = save(&mut s, &kept, sha);
            assert_eq!(save(&mut s, &format!("{path} {sha}.md"), "empty"), TO_SEND);
            is
        };
        assert_eq!(along("x.md", None, "x1"), WAITS);
        assert_eq!(along("X.md", None, "x2"), WAITS);
        assert_eq!(along("elsewhere.md", Some("gg"), "g1"), WAITS);
        assert_eq!(along("elsewhere.md", Some("g1"), "g2"), WAITS);
        assert_eq!(along("elsewhere.md", Some("other"), "o1"), TO_SEND);
        assert_eq!(along("elsewhere.md", None, "o2"), TO_SEND);

        // After the yes nothing waits.
        s.share_waiting("p").unwrap();
        s.wait_along("p", "x.md", Some("xx"), &[(3, Some("x3"))])
            .unwrap();
        assert_eq!(save(&mut s, "late.md", "x3"), TO_SEND);
    }

    /// What waits for a person's yes is copied over a file that is on its way to the team. The
    /// first write is finished, and what waits isn't sent after it. What the team has already
    /// needs no yes.
    #[test]
    fn what_waits_is_not_sent_in_a_file_on_its_way_or_that_the_team_has() {
        let mut s = waiting(&[("mine.md", "mm"), ("local.md", "tt")]);
        let waits = WAITS;
        let is = |f: &FileRow| (f.sync, f.held);
        for (n, again) in ["mm", "m2"].into_iter().enumerate() {
            let path = format!("team-{n}.md");
            let f = s
                .record_change(&change("p", &path, None, Some("aa")), T0)
                .unwrap();
            let write = format!("w-{n}");
            s.claim_write(&f.id, &write).unwrap().unwrap();
            s.record_change(&change("p", &path, Some("aa"), Some("mm")), T0)
                .unwrap();
            // Changed again meanwhile, or not.
            s.record_change(&change("p", &path, Some("mm"), Some(again)), T0)
                .unwrap();
            accepted(&mut s, &write, &view(&f.id, &path, 1, Some("aa"))).unwrap();
            assert_eq!(s.claim_write(&f.id, "w-next").unwrap(), None, "{again}");
            assert_eq!(is(&s.file(&f.id).unwrap()), waits, "{again}");
        }

        // A file of the team with the same content as one that waits: it is renamed as any other.
        s.record_head("p", &view("f-t", "teams.md", 1, Some("tt")), false)
            .unwrap();
        s.pulled("f-t", 1, Some("tt"), Some(&stat("tt")), None, T0)
            .unwrap();
        s.record_change(&change("p", "teams.md", Some("tt"), None), T0)
            .unwrap();
        let f = s
            .record_change(&change("p", "renamed.md", None, Some("tt")), T0)
            .unwrap();
        assert_eq!(is(&f), (FileSync::Pending, None));
        // In a person's own files the team doesn't have it.
        let mut own = view("f-own", "personal/own.md", 1, Some("mm"));
        own.visibility = Visibility::Personal.into();
        s.record_head("p", &own, false).unwrap();
        let f = s
            .record_change(&change("p", "from-own.md", None, Some("mm")), T0)
            .unwrap();
        assert_eq!(is(&f), waits);
    }

    #[test]
    fn adopting_a_project_moves_its_files_and_keeps_their_history() {
        let mut s = store();
        let r = repo(&mut s);
        let mine = s.ensure_project(&r.id, &free, "p-mine", T0).unwrap();
        s.record_change(&change(&mine.id, "a.md", None, Some("aa")), T0)
            .unwrap();
        s.record_change(&change(&mine.id, "a.md", Some("aa"), Some("bb")), T0)
            .unwrap();
        // The team keeps this project under another id, and has other files.
        s.create_project("p-team", "app-team", "app-team").unwrap();
        s.record_change(&change("p-team", "b.md", None, Some("cc")), T0)
            .unwrap();
        // The same path in both: refused, and nothing moved.
        s.record_change(&change("p-team", "c.md", None, Some("dd")), T0)
            .unwrap();
        let mut clash = change(&mine.id, "c.md", None, Some("ee"));
        clash.new_id = "file-c-mine".into();
        s.record_change(&clash, T0).unwrap();
        let err = s.adopt_project(&mine.id, "p-team").unwrap_err();
        assert!(matches!(err, StoreError::Refused(r) if r.code == Code::Stale));
        assert_eq!(s.files(&mine.id).unwrap().len(), 2);

        s.record_change(&change(&mine.id, "c.md", Some("ee"), None), T0)
            .unwrap();
        // The same file in both is no clash: the team's stays, this one keeps its history.
        s.record_change(&change("p-team", "same.md", None, Some("11")), T0)
            .unwrap();
        let mut twin = change(&mine.id, "same.md", None, Some("11"));
        twin.new_id = "file-same-mine".into();
        s.record_change(&twin, T0).unwrap();
        s.set_session_plan_file("s-1", "file-same-mine").unwrap();
        s.adopt_project(&mine.id, "p-team").unwrap();
        let stays = s.file_at("p-team", "same.md").unwrap().unwrap();
        assert_eq!(stays.id, "file-same.md");
        assert_eq!(s.session_plan_file("s-1").unwrap().unwrap().id, stays.id);
        let gone = s.file("file-same-mine").unwrap();
        assert!(!gone.on_disk && !gone.unsent(), "{gone:?}");
        assert_eq!(s.versions(&gone.id).unwrap().len(), 1);
        assert!(
            matches!(s.project(&mine.id), Err(StoreError::Refused(r)) if r.code == Code::NotFound)
        );
        let moved = s.file_at("p-team", "a.md").unwrap().unwrap();
        assert_eq!(moved.id, "file-a.md");
        assert_eq!(moved.disk_sha256.as_deref(), Some("bb"));
        assert_eq!(s.versions(&moved.id).unwrap().len(), 2);
        assert_eq!(s.project_of(&r.id).unwrap().unwrap().id, "p-team");
        // A project this machine doesn't keep yet: the files keep their ids under the new one.
        let r2 = s
            .ensure_repository(
                &crate::RepositorySpec {
                    root_key: "path:/work/b".into(),
                    name: "b".into(),
                },
                T0,
            )
            .unwrap();
        let other = s.ensure_project(&r2.id, &free, "p-b", T0).unwrap();
        s.record_change(&change(&other.id, "x.md", None, Some("ff")), T0)
            .unwrap();
        s.adopt_project(&other.id, "p-b-team").unwrap();
        assert_eq!(s.file("file-x.md").unwrap().project_id, "p-b-team");
        assert_eq!(s.versions("file-x.md").unwrap().len(), 1);
    }

    #[test]
    fn pruning_never_removes_a_blob_a_write_still_needs() {
        let mut s = store();
        let p = team_project(&mut s);
        let f = s
            .record_change(&change(&p, "a.md", None, Some("v0")), T0)
            .unwrap();
        s.claim_write(&f.id, "w-1").unwrap().unwrap();
        let mut seen = "v0".to_owned();
        for n in 1..=25 {
            let sha = format!("v{n}");
            s.record_change(&change(&p, "a.md", Some(&seen), Some(&sha)), T0)
                .unwrap();
            seen = sha;
        }
        let later = T0 + rules::project_file::VERSION_KEEP + rules::Millis(1);
        let freed = s.prune_file_history(later).unwrap();
        // v0 is the write in flight; v6…v25 are the newest 20.
        assert!(!freed.contains(&"v0".to_owned()), "{freed:?}");
        assert!(freed.contains(&"v1".to_owned()), "{freed:?}");
        assert!(!freed.iter().any(|f| f == "v25"));
        assert_eq!(s.versions(&f.id).unwrap().len(), 20);
        assert_eq!(
            s.claim_write(&f.id, "w-2")
                .unwrap()
                .unwrap()
                .sha256
                .as_deref(),
            Some("v0")
        );
    }

    #[test]
    fn a_read_only_file_is_pulled_and_never_sent() {
        let mut s = store();
        s.create_project("lib", "lib", "lib").unwrap();
        s.conn()
            .execute(
                "UPDATE projects SET home = 'team', team_id = 't', read_only = 1 WHERE id = 'lib'",
                [],
            )
            .unwrap();
        let seen = s
            .record_head("lib", &view("f-1", "a.md", 2, Some("aa")), false)
            .unwrap();
        let HeadSeen::Fetch(row) = seen else {
            panic!("{seen:?}")
        };
        assert_eq!(row.held, Some(HeldBack::ReadOnly));
        let after = s
            .pulled("f-1", 2, Some("aa"), Some(&stat("aa")), None, T0)
            .unwrap();
        assert_eq!(after.sync, FileSync::Synced);
        // Edited here: held back, never claimed.
        let edited = s
            .record_change(&change("lib", "a.md", Some("aa"), Some("bb")), T0)
            .unwrap();
        assert_eq!(edited.held, Some(HeldBack::ReadOnly));
        assert_eq!(s.claim_write("f-1", "w-1").unwrap(), None);
        // The team's version goes back over it, though the team has nothing newer.
        let back = s
            .pulled("f-1", 2, Some("aa"), Some(&stat("aa")), None, T0)
            .unwrap();
        assert_eq!((back.sync, back.held), (FileSync::Synced, None));
        // Edited again, and the team saves a newer version: it replaces the edit.
        s.record_change(&change("lib", "a.md", Some("aa"), Some("cc")), T0)
            .unwrap();
        s.record_head("lib", &view("f-1", "a.md", 3, Some("dd")), false)
            .unwrap();
        let newer = s
            .pulled("f-1", 3, Some("dd"), Some(&stat("dd")), None, T0)
            .unwrap();
        assert_eq!((newer.sync, newer.base_version), (FileSync::Synced, 3));
        // A clean file pulled again at the same version is left as it is.
        let again = s
            .pulled("f-1", 3, Some("dd"), Some(&stat("dd")), None, T0)
            .unwrap();
        assert_eq!(again.base_version, 3);
        // The team deletes it, and the agent makes it again: the delete goes back over it.
        s.record_head("lib", &view("f-1", "a.md", 4, None), false)
            .unwrap();
        let gone = s.pulled("f-1", 4, None, None, None, T0).unwrap();
        assert!(gone.base_deleted);
        let made = s
            .record_change(&change("lib", "a.md", None, Some("ee")), T0)
            .unwrap();
        assert_eq!(made.held, Some(HeldBack::ReadOnly));
        let removed = s.pulled("f-1", 4, None, None, None, T0).unwrap();
        assert_eq!((removed.sync, removed.on_disk), (FileSync::Synced, false));
        assert!(removed.base_deleted && removed.base_sha256.is_none());
    }

    #[test]
    fn a_team_file_at_the_path_of_a_file_never_sent_waits_for_it_to_move() {
        let mut s = store();
        let p = team_project(&mut s);
        let mine = s
            .record_change(&change(&p, "a.md", None, Some("aa")), T0)
            .unwrap();
        let seen = s
            .record_head(&p, &view("f-team", "a.md", 1, Some("bb")), false)
            .unwrap();
        assert!(matches!(seen, HeadSeen::PathTaken(ref r) if r.id == mine.id));
        s.move_aside(&mine.id, "a (mine).md").unwrap();
        let seen = s
            .record_head(&p, &view("f-team", "a.md", 1, Some("bb")), false)
            .unwrap();
        assert!(matches!(seen, HeadSeen::Fetch(_)), "{seen:?}");
    }

    /// The path of a team's file becomes a file name on this machine: one the rules refuse
    /// (out of the folder, into `.git`, the marker) is never recorded.
    #[test]
    fn a_team_file_with_a_path_the_rules_refuse_is_not_recorded() {
        let mut s = store();
        let p = team_project(&mut s);
        for (n, path) in [
            "../outside.md",
            "/etc/passwd",
            ".git/hooks/pre-commit",
            ".Rondun-Project",
            "a\\b.md",
        ]
        .iter()
        .enumerate()
        {
            let seen = s
                .record_head(&p, &view(&format!("f-{n}"), path, 1, Some("aa")), false)
                .unwrap();
            assert!(matches!(seen, HeadSeen::BadPath), "{path}: {seen:?}");
        }
        assert!(s.files(&p).unwrap().is_empty());
    }

    #[test]
    fn leaving_a_project_clears_its_removed_files_and_its_unsent_deletes() {
        use rules::project::ProjectHomeMove;
        let mut s = store();
        let p = team_project(&mut s);
        for (path, version) in [("clean.md", 1), ("deleted.md", 1)] {
            let id = format!("f-{path}");
            s.record_head(&p, &view(&id, path, version, Some("aa")), false)
                .unwrap();
            s.pulled(&id, version, Some("aa"), Some(&stat("aa")), None, T0)
                .unwrap();
        }
        // The person deleted one before leaving; it was never sent.
        s.record_change(&change(&p, "deleted.md", Some("aa"), None), T0)
            .unwrap();
        s.project_home(&p, ProjectHomeMove::Leave, None).unwrap();
        // Still a clean copy on disk: refused.
        assert!(
            s.project_home(&p, ProjectHomeMove::LeftCleared, None)
                .is_err()
        );
        // The core removes it, as any removal is recorded.
        s.record_change(&change(&p, "clean.md", Some("aa"), None), T0)
            .unwrap();
        let left = s
            .project_home(&p, ProjectHomeMove::LeftCleared, None)
            .unwrap();
        assert_eq!(left.home, Home::Machine);
        assert_eq!(s.files(&p).unwrap(), vec![]);
    }

    pub(crate) fn stale_without_copy(team: &ProjectFileView) -> WriteAnswer {
        WriteAnswer::Refused(ErrorBody {
            error: api::error::ErrorDetail {
                code: Code::Stale.into(),
                message: "Someone changed it.".into(),
            },
            current: Some(Current::ProjectFile(Box::new(
                api::project::ProjectFileNow {
                    file: team.clone(),
                    conflict_copy: None,
                },
            ))),
            team_copy: None,
            retry_after_ms: None,
        })
    }

    #[test]
    fn a_delete_that_meets_a_newer_edit_is_dropped_and_the_file_is_fetched() {
        let mut s = store();
        let p = team_project(&mut s);
        s.record_head(&p, &view("f-1", "a.md", 1, Some("aa")), false)
            .unwrap();
        s.pulled("f-1", 1, Some("aa"), Some(&stat("aa")), None, T0)
            .unwrap();
        s.record_change(&change(&p, "a.md", Some("aa"), None), T0)
            .unwrap();
        let w = s.claim_write("f-1", "w-1").unwrap().unwrap();
        assert_eq!(w.sha256, None);
        let team = view("f-1", "a.md", 2, Some("bb"));
        let dropped = SyncMove::DeleteDropped {
            disk_is_what_was_sent: true,
        };
        let r = s
            .settle_write("w-1", dropped, &stale_without_copy(&team))
            .unwrap();
        assert_eq!(r.sync, FileSync::Synced);
        assert_eq!(r.write_id, None);
        assert_eq!(r.head_version, 2);
        assert_eq!(r.head_sha256.as_deref(), Some("bb"));
        assert!(!r.head_deleted);
        assert_eq!(r.word, FileWord::Incoming);
        // The next pass fetches the team's version, as for any newer head.
        let seen = s.record_head(&p, &team, false).unwrap();
        assert!(matches!(seen, HeadSeen::Fetch(_)), "{seen:?}");
        let back = s
            .pulled("f-1", 2, Some("bb"), Some(&stat("bb")), None, T0)
            .unwrap();
        assert_eq!(back.disk_sha256.as_deref(), Some("bb"));
        assert_eq!(back.sync, FileSync::Synced);
        // Settled already: the same answer again changes nothing.
        assert!(
            s.settle_write("w-1", dropped, &stale_without_copy(&team))
                .is_err()
        );
    }

    #[test]
    fn only_a_delete_is_dropped() {
        let mut s = store();
        let p = team_project(&mut s);
        let f = s
            .record_change(&change(&p, "a.md", None, Some("aa")), T0)
            .unwrap();
        s.claim_write(&f.id, "w-1").unwrap().unwrap();
        let team = view(&f.id, "a.md", 2, Some("bb"));
        let err = s
            .settle_write(
                "w-1",
                SyncMove::DeleteDropped {
                    disk_is_what_was_sent: true,
                },
                &stale_without_copy(&team),
            )
            .unwrap_err();
        assert!(matches!(err, StoreError::Refused(r) if r.code == Code::BadInput));
        assert_eq!(s.file(&f.id).unwrap().write_id.as_deref(), Some("w-1"));
    }

    #[test]
    fn the_head_keeps_its_sha256_so_a_cut_fetch_is_finished_here() {
        let mut s = store();
        let p = team_project(&mut s);
        s.record_head(&p, &view("f-1", "a.md", 1, Some("aa")), false)
            .unwrap();
        s.pulled("f-1", 1, Some("aa"), Some(&stat("aa")), None, T0)
            .unwrap();
        let seen = s
            .record_head(&p, &view("f-1", "a.md", 2, Some("bb")), false)
            .unwrap();
        let HeadSeen::Fetch(row) = seen else {
            panic!("{seen:?}")
        };
        assert_eq!(row.head_sha256.as_deref(), Some("bb"));
        // The fetch replaced the file, then stopped: the scan finds the head's bytes on disk.
        assert_eq!(
            s.file("f-1").unwrap().head_sha256,
            Some("bb".to_owned()),
            "the core compares the disk with this and calls pulled"
        );
        s.pulled("f-1", 2, Some("bb"), Some(&stat("bb")), None, T0)
            .unwrap();
        // A delete has no SHA-256.
        s.record_head(&p, &view("f-1", "a.md", 3, None), false)
            .unwrap();
        let f = s.file("f-1").unwrap();
        assert!(f.head_deleted);
        assert_eq!(f.head_sha256, None);
    }

    #[test]
    fn a_file_restored_after_its_delete_was_pulled_comes_back() {
        let mut s = store();
        let p = team_project(&mut s);
        s.record_head(&p, &view("f-1", "notes/old.md", 1, Some("aa")), false)
            .unwrap();
        s.pulled("f-1", 1, Some("aa"), Some(&stat("aa")), None, T0)
            .unwrap();
        // Deleted in the browser: this machine removes it.
        let seen = s
            .record_head(&p, &view("f-1", "notes/old.md", 2, None), false)
            .unwrap();
        assert!(matches!(seen, HeadSeen::Remove(_)), "{seen:?}");
        let gone = s.pulled("f-1", 2, None, None, None, T0).unwrap();
        assert_eq!((gone.sync, gone.on_disk), (FileSync::Synced, false));
        // Restored: version 3 has content again.
        let seen = s
            .record_head(&p, &view("f-1", "notes/old.md", 3, Some("aa")), false)
            .unwrap();
        let HeadSeen::Fetch(row) = seen else {
            panic!("{seen:?}")
        };
        assert_eq!(row.word, FileWord::Incoming);
        assert_eq!(row.head_version, 3);
        let back = s
            .pulled("f-1", 3, Some("aa"), Some(&stat("aa")), None, T0)
            .unwrap();
        assert_eq!(back.sync, FileSync::Synced);
        assert!(back.on_disk);
        assert_eq!(back.base_version, 3);
    }

    #[test]
    fn a_stale_answer_keeps_the_write_until_both_files_are_in_place() {
        let mut s = store();
        let p = team_project(&mut s);
        let f = s
            .record_change(&change(&p, "a.md", None, Some("aa")), T0)
            .unwrap();
        s.claim_write(&f.id, "w-1").unwrap().unwrap();
        let team = view(&f.id, "a.md", 2, Some("tt"));
        let copy = view("f-copy", "a (conflict).md", 1, Some("aa"));
        let body = ErrorBody {
            error: api::error::ErrorDetail {
                code: Code::Stale.into(),
                message: "Someone changed it.".into(),
            },
            current: Some(Current::ProjectFile(Box::new(
                api::project::ProjectFileNow {
                    file: team.clone(),
                    conflict_copy: Some(copy.clone()),
                },
            ))),
            team_copy: None,
            retry_after_ms: None,
        };
        let r = s
            .settle_write("w-1", SyncMove::Stale, &WriteAnswer::Refused(body))
            .unwrap();
        assert_eq!(r.sync, FileSync::Conflict);
        assert_eq!(r.write_id.as_deref(), Some("w-1"));
        // The resend is the same write until the copy is placed.
        assert_eq!(
            s.claim_write(&f.id, "w-2").unwrap().unwrap().write_id,
            "w-1"
        );
        let placed = s.conflict_placed(&f.id, &copy, true).unwrap();
        assert_eq!(placed.sync, FileSync::Synced);
        assert_eq!(placed.base_version, 2);
        assert_eq!(placed.disk_sha256.as_deref(), Some("tt"));
        assert_eq!(s.file("f-copy").unwrap().disk_sha256.as_deref(), Some("aa"));
        // Again: the same answer.
        assert_eq!(s.conflict_placed(&f.id, &copy, true).unwrap(), placed);
    }

    /// A write of the file at `path` that met `now`, the team's file there, and its copy.
    fn met(s: &mut Store, p: &str, path: &str, now: &ProjectFileView) -> ProjectFileView {
        let f = s.file_at(p, path).unwrap().unwrap();
        s.claim_write(&f.id, "w-1").unwrap().unwrap();
        let sent = f.disk_sha256.as_deref();
        let copy = view("f-copy", "a (conflict).md", 1, sent);
        let body = ErrorBody {
            error: api::error::ErrorDetail {
                code: Code::Stale.into(),
                message: "Someone changed it.".into(),
            },
            current: Some(Current::ProjectFile(Box::new(
                api::project::ProjectFileNow {
                    file: now.clone(),
                    conflict_copy: Some(copy.clone()),
                },
            ))),
            team_copy: None,
            retry_after_ms: None,
        };
        s.settle_write("w-1", SyncMove::Stale, &WriteAnswer::Refused(body))
            .unwrap();
        copy
    }

    /// The team had a file at the path of one made here. From then on it is that file, by its id.
    #[test]
    fn a_new_file_whose_path_the_team_has_becomes_the_teams_file() {
        for edited_again in [false, true] {
            let mut s = store();
            let p = team_project(&mut s);
            let mine = s
                .record_change(&change(&p, "a.md", None, Some("aa")), T0)
                .unwrap();
            let copy = met(&mut s, &p, "a.md", &view("f-team", "a.md", 3, Some("tt")));
            if edited_again {
                s.record_change(&change(&p, "a.md", Some("aa"), Some("ab")), T0)
                    .unwrap();
            }
            let placed = s.conflict_placed(&mine.id, &copy, !edited_again).unwrap();
            assert_eq!((placed.id.as_str(), placed.head_version), ("f-team", 3));
            let now = (placed.sync, placed.base_version);
            let want = match edited_again {
                true => (FileSync::Pending, 0),
                false => (FileSync::Synced, 3),
            };
            assert_eq!(now, want);
            assert!(s.file(&mine.id).is_err(), "one row");
            let its = s.file("f-copy").unwrap().conflict_of;
            assert_eq!(its.as_deref(), Some("f-team"));
            // Again, by the id it had: the same answer.
            let again = s.conflict_placed(&mine.id, &copy, !edited_again);
            assert_eq!(again.unwrap(), placed);
            // What the team saves next is heard of.
            let seen = s.record_head(&p, &view("f-team", "a.md", 4, Some("uu")), false);
            let seen = seen.unwrap();
            assert_eq!(matches!(seen, HeadSeen::Fetch(_)), !edited_again);
            assert_eq!(s.file("f-team").unwrap().head_version, 4);
        }
    }

    /// The team deleted the file and made another at its path, while an edit of the old one was on
    /// its way. Each file counts its versions apart: the fifth of the old one is none of the new.
    #[test]
    fn a_file_that_becomes_another_one_forgets_the_versions_it_had() {
        let mut s = store();
        let p = team_project(&mut s);
        s.record_head(&p, &view("f-old", "a.md", 5, Some("aa")), false)
            .unwrap();
        s.pulled("f-old", 5, Some("aa"), Some(&stat("aa")), None, T0)
            .unwrap();
        s.record_change(&change(&p, "a.md", Some("aa"), Some("ab")), T0)
            .unwrap();
        let copy = met(&mut s, &p, "a.md", &view("f-new", "a.md", 1, Some("nn")));
        let placed = s.conflict_placed("f-old", &copy, true).unwrap();
        assert_eq!(placed.id, "f-new");
        assert_eq!((placed.base_version, placed.head_version), (1, 1));
        assert_eq!(placed.disk_sha256.as_deref(), Some("nn"));
        let seen = s
            .record_head(&p, &view("f-new", "a.md", 2, Some("mm")), false)
            .unwrap();
        assert!(matches!(seen, HeadSeen::Fetch(_)), "{seen:?}");
    }

    /// Before 0.2.21 a conflict's original kept the id it had here. The team's next change of the
    /// file gives it the team's, whatever is saved here.
    #[test]
    fn a_file_settled_under_an_id_of_its_own_takes_the_teams() {
        for edited in [false, true] {
            let mut s = store();
            let p = team_project(&mut s);
            s.record_head(&p, &view("f-own", "a.md", 2, Some("aa")), false)
                .unwrap();
            s.pulled("f-own", 2, Some("aa"), Some(&stat("aa")), None, T0)
                .unwrap();
            if edited {
                s.record_change(&change(&p, "a.md", Some("aa"), Some("ab")), T0)
                    .unwrap();
            }
            // A deleted file of the team's at the path says nothing about this one while it isn't
            // known whether the team has a file of this id; one with fewer versions never does.
            let gone = s.record_head(&p, &view("f-gone", "a.md", 7, None), false);
            assert!(matches!(gone.unwrap(), HeadSeen::MaybeThis(ref r) if r.id == "f-own"));
            let gone = s.record_head(&p, &view("f-gone", "a.md", 2, None), false);
            assert!(matches!(gone.unwrap(), HeadSeen::PathTaken(_)));
            // The same version with another content is another file.
            let other = s.record_head(&p, &view("f-team", "a.md", 2, Some("zz")), false);
            assert!(matches!(other.unwrap(), HeadSeen::PathTaken(_)));
            assert_eq!(s.file_at(&p, "a.md").unwrap().unwrap().id, "f-own");

            let seen = s
                .record_head(&p, &view("f-team", "a.md", 4, Some("bb")), false)
                .unwrap();
            let r = s.file_at(&p, "a.md").unwrap().unwrap();
            assert_eq!((r.id.as_str(), r.base_version), ("f-team", 2));
            assert_eq!(r.head_version, 4);
            assert_eq!(matches!(seen, HeadSeen::Fetch(_)), !edited, "{seen:?}");
            assert_eq!(matches!(seen, HeadSeen::Later(_)), edited, "{seen:?}");
        }
    }

    /// The file `id` of the team, here at `version` with the content `sha`.
    fn pulled_at(s: &mut Store, p: &str, id: &str, version: i64, sha: &str) {
        s.record_head(p, &view(id, "a.md", version, Some(sha)), false)
            .unwrap();
        s.pulled(id, version, Some(sha), Some(&stat(sha)), None, T0)
            .unwrap();
    }

    /// The same, when the team deleted the file: it is the deleted one once the team says that it
    /// has none of its id, and then goes or is sent as any file that the team deleted.
    #[test]
    fn a_file_under_an_id_of_its_own_is_the_one_that_the_team_deleted() {
        for edited in [false, true] {
            let mut s = store();
            let p = team_project(&mut s);
            pulled_at(&mut s, &p, "f-own", 2, "aa");
            if edited {
                s.record_change(&change(&p, "a.md", Some("aa"), Some("ab")), T0)
                    .unwrap();
            }
            let gone = view("f-gone", "a.md", 3, None);
            // An id of another file here says nothing about this one.
            let seen = s.record_head_of(&p, &gone, false, "f-other").unwrap();
            assert!(matches!(seen, HeadSeen::MaybeThis(ref r) if r.id == "f-own"));
            let seen = s.record_head_of(&p, &gone, false, "f-own").unwrap();
            let r = s.file_at(&p, "a.md").unwrap().unwrap();
            assert_eq!((r.id.as_str(), r.base_version), ("f-gone", 2));
            assert_eq!((r.head_version, r.head_deleted), (3, true));
            assert_eq!(matches!(seen, HeadSeen::Remove(_)), !edited, "{seen:?}");
            assert_eq!(matches!(seen, HeadSeen::Later(_)), edited, "{seen:?}");
            // Again: it has the team's id, so nothing is asked.
            assert_eq!(s.record_head(&p, &gone, false).unwrap(), seen);
        }
    }

    /// A write of a file here made the team's file: what the row had were versions of another one,
    /// and the new one counts from 1. A teammate may have saved it before the answer came.
    #[test]
    fn a_write_that_made_the_file_forgets_the_versions_of_another() {
        for (head, sha) in [(1, "ab"), (3, "zz"), (4, "zz")] {
            let mut s = store();
            let p = team_project(&mut s);
            pulled_at(&mut s, &p, "f-own", 4, "aa");
            s.record_change(&change(&p, "a.md", Some("aa"), Some("ab")), T0)
                .unwrap();
            let w = s.claim_write("f-own", "w-1").unwrap().unwrap();
            assert_eq!(w.base_version, 4);
            let made = WriteAnswer::Created(view("f-own", "a.md", head, Some(sha)));
            let mv = SyncMove::Accepted {
                disk_is_what_was_sent: true,
            };
            let r = s.settle_write("w-1", mv, &made).unwrap();
            assert_eq!((r.base_version, r.head_version), (1, head));
            assert_eq!(r.head_sha256.as_deref(), Some(sha));
            assert_eq!(r.sync, FileSync::Synced);
            let numbers = s.versions("f-own").unwrap();
            let numbers: Vec<_> = numbers
                .iter()
                .filter(|v| v.server_version.is_some())
                .collect();
            assert_eq!(numbers.len(), 1, "{numbers:?}");
            assert_eq!(numbers[0].sha256.as_deref(), Some("ab"));
            assert_eq!(numbers[0].server_version, Some(1));
        }
    }

    /// The team has what was sent already, in a file with fewer versions than the row knew of
    /// another: it is that one, at that version.
    #[test]
    fn a_write_answered_with_another_file_forgets_the_versions_it_had() {
        let mut s = store();
        let p = team_project(&mut s);
        pulled_at(&mut s, &p, "f-own", 4, "aa");
        s.record_change(&change(&p, "a.md", Some("aa"), Some("ab")), T0)
            .unwrap();
        s.claim_write("f-own", "w-1").unwrap().unwrap();
        let r = accepted(&mut s, "w-1", &view("f-team", "a.md", 1, Some("ab"))).unwrap();
        assert_eq!((r.id.as_str(), r.sync), ("f-team", FileSync::Synced));
        assert_eq!((r.base_version, r.head_version), (1, 1));
        assert_eq!(r.head_sha256.as_deref(), Some("ab"));
    }

    /// The versions of the team's file `file`, the first one first: what each was written on, and its
    /// content (`None`: a delete).
    fn versions_of(file: ProjectFileView, all: &[(i64, Option<&str>)]) -> ProjectFileVersions {
        let example = api::examples::all()
            .into_iter()
            .find(|e| e.name == "project_file_versions")
            .expect("an example of versions");
        let example: api::requests::One<ProjectFileVersions> =
            serde_json::from_value(example.json).unwrap();
        let versions = all.iter().zip(1..).map(|((on, sha), version)| {
            let mut v = example.view.versions[0].clone();
            (v.version, v.base_version) = (version, *on);
            v.sha256 = sha.map(str::to_owned);
            v
        });
        let mut versions: Vec<_> = versions.collect();
        versions.reverse();
        ProjectFileVersions { file, versions }
    }

    /// The row has the versions of another file, up to 4 with the content `aa`. The team made a file
    /// of its id with a write on version 4, and has 1 or 4 versions of it. Heard of, that changes
    /// nothing until the team said which versions it has. Then the row counts as the team does.
    #[test]
    fn a_file_that_the_team_made_anew_counts_its_versions_from_1() {
        for (edited, version) in [(false, 1), (true, 1), (false, 4), (true, 4)] {
            let mut s = store();
            let p = team_project(&mut s);
            pulled_at(&mut s, &p, "f", 4, "aa");
            if edited {
                s.record_change(&change(&p, "a.md", Some("aa"), Some("ab")), T0)
                    .unwrap();
            }
            let asked = s.file("f").unwrap();
            let head = view("f", "a.md", version, Some("nn"));
            let seen = s.record_head(&p, &head, false).unwrap();
            assert_eq!(seen, HeadSeen::Earlier(asked.clone()));
            assert_eq!(s.file("f").unwrap(), asked, "nothing changed");

            let mut all = vec![(4, Some("n1")), (1, Some("n2")), (2, None), (3, Some("nn"))];
            if version == 1 {
                all = vec![(4, Some("nn"))];
            }
            let its = versions_of(head.clone(), &all);
            // An edit goes on nothing of the team's. A text that was up to date with the other file
            // is older than all that the team has: it stays until the team's newest takes its place.
            // Only the first version has none before it: nothing of it is here.
            let older = if edited { 0 } else { version - 1 };
            assert_eq!(asked.based_on(&its), Some(older));
            let seen = s.count_again(&asked, &its, false, T0).unwrap();
            let r = s.file("f").unwrap();
            assert_eq!((r.base_version, r.head_version), (older, version));
            if !edited {
                assert_eq!((r.sync, r.on_disk), (FileSync::Synced, older > 0));
                assert_eq!(r.disk_sha256.as_deref(), (older > 0).then_some("aa"));
                assert_eq!(seen, HeadSeen::Fetch(r));
                s.pulled("f", version, Some("nn"), Some(&stat("nn")), None, T0)
                    .unwrap();
            }
            let r = s.file("f").unwrap();
            assert_eq!(r.head_version, version);
            assert_eq!(r.head_sha256.as_deref(), Some("nn"));
            if edited {
                assert_eq!((r.base_version, r.sync), (0, FileSync::Pending));
                assert_eq!(r.disk_sha256.as_deref(), Some("ab"));
                let w = s.claim_write("f", "w-1").unwrap().unwrap();
                assert_eq!(w.base_version, 0);
            } else {
                assert_eq!((r.base_version, r.sync), (version, FileSync::Synced));
                assert_eq!(r.disk_sha256.as_deref(), Some("nn"));
            }
            let seen = s.record_head(&p, &head, false).unwrap();
            assert_eq!(matches!(seen, HeadSeen::Current(_)), !edited, "{seen:?}");
            assert_eq!(matches!(seen, HeadSeen::Later(_)), edited, "{seen:?}");
        }
    }

    /// The same, when the team's file is a delete, was deleted for good, or has the row's content as
    /// one of its versions.
    #[test]
    fn a_file_with_versions_of_another_counts_as_the_team_does() {
        let live = |version| view("f", "a.md", version, Some("nn"));
        let deleted = view("f", "a.md", 2, None);
        let mut gone = deleted.clone();
        gone.status = FileStatus::Gone.into();
        let made = (4, Some("nn"));
        for (its, based_on, todo) in [
            (versions_of(deleted, &[made, (1, None)]), 1, "remove"),
            (versions_of(gone, &[]), 1, "remove"),
            // The text here is the team's first or second version: only the numbers were wrong.
            (
                versions_of(live(2), &[(4, Some("aa")), (1, Some("nn"))]),
                1,
                "fetch",
            ),
            (
                versions_of(view("f", "a.md", 2, Some("aa")), &[made, (1, Some("aa"))]),
                2,
                "same",
            ),
        ] {
            let mut s = store();
            let p = team_project(&mut s);
            pulled_at(&mut s, &p, "f", 4, "aa");
            let asked = s.file("f").unwrap();
            let seen = s.record_head(&p, &its.file, false).unwrap();
            assert!(matches!(seen, HeadSeen::Earlier(_)), "{seen:?}");
            let seen = s.count_again(&asked, &its, false, T0).unwrap();
            let r = s.file("f").unwrap();
            assert_eq!((r.base_version, r.head_version), (based_on, 2));
            assert_eq!(r.sync, FileSync::Synced);
            // Nothing says that it left the folder before it did.
            assert!(r.on_disk);
            let want = match todo {
                "remove" => HeadSeen::Remove(r),
                "fetch" => HeadSeen::Fetch(r),
                _ => HeadSeen::Current(r),
            };
            assert_eq!(seen, want);
            assert_eq!(s.record_head(&p, &its.file, false).unwrap(), seen);
        }
    }

    /// The team cleared a file that nobody deleted: its person was out of the team. What is here
    /// stays as it is, and nothing newer comes any more.
    #[test]
    fn what_the_team_cleared_and_nobody_deleted_stays_here() {
        let path = "personal/a.md";
        let cleared = |id: &str, version| {
            let mut v = view(id, path, version, Some("nn"));
            v.status = FileStatus::Gone.into();
            v
        };
        for (id, version) in [("f", 2), ("f", 1), ("f", 3), ("f-team", 3)] {
            for edited in [false, true] {
                let mut s = store();
                let p = team_project(&mut s);
                s.record_head(&p, &view("f", path, 2, Some("aa")), false)
                    .unwrap();
                s.pulled("f", 2, Some("aa"), Some(&stat("aa")), None, T0)
                    .unwrap();
                if edited {
                    s.record_change(&change(&p, path, Some("aa"), Some("ab")), T0)
                        .unwrap();
                }
                let was = s.file("f").unwrap();
                let v = cleared(id, version);
                let seen = s.record_head(&p, &v, false).unwrap();
                let why = format!("{id} at {version}, edited: {edited}: {seen:?}");
                let nothing_to_do = match seen {
                    HeadSeen::Current(ref r) => !edited && *r == was,
                    HeadSeen::Later(ref r) => edited && *r == was,
                    HeadSeen::PathTaken(ref r) => id != "f" && *r == was,
                    _ => false,
                };
                assert!(nothing_to_do, "{why}");
                assert_eq!(s.file("f").unwrap(), was, "{why}");
            }
        }
        // One whose newer version had not come yet: it doesn't come now.
        let mut s = store();
        let p = team_project(&mut s);
        s.record_head(&p, &view("f", path, 2, Some("aa")), false)
            .unwrap();
        s.pulled("f", 2, Some("aa"), Some(&stat("aa")), None, T0)
            .unwrap();
        let newer = view("f", path, 3, Some("nn"));
        let seen = s.record_head(&p, &newer, false).unwrap();
        assert!(matches!(seen, HeadSeen::Fetch(_)), "{seen:?}");
        let seen = s.record_head(&p, &cleared("f", 3), false).unwrap();
        assert!(matches!(seen, HeadSeen::Current(_)), "{seen:?}");
        let r = s.file("f").unwrap();
        assert_eq!((r.base_version, r.head_version, r.on_disk), (2, 2, true));
        assert_eq!(r.word, FileWord::Synced);
    }

    /// The team's server was put back to an earlier copy: nothing says that the file there is another
    /// one, and the text here may be the only one. It stays. So does a row that changed since the
    /// team was asked, or whose write is on its way.
    #[test]
    fn a_file_whose_versions_the_team_lost_stays_and_so_does_one_that_changed() {
        let mut s = store();
        let p = team_project(&mut s);
        pulled_at(&mut s, &p, "f", 4, "aa");
        let asked = s.file("f").unwrap();
        let head = view("f", "a.md", 2, Some("nn"));
        let its = versions_of(head.clone(), &[(0, Some("n1")), (1, Some("nn"))]);
        assert_eq!(asked.based_on(&its), None);
        let seen = s.count_again(&asked, &its, false, T0).unwrap();
        assert_eq!(seen, HeadSeen::Current(asked.clone()));
        assert_eq!(s.file("f").unwrap(), asked);
        // A conflict copy's first version says the one that its writer had seen.
        let mut copy = versions_of(head.clone(), &[(3, Some("nn"))]);
        copy.file.conflict_of = Some(api::project::ConflictOf {
            file: api::common::ProjectFileId::new("f-other"),
            path: "a.md".into(),
            base_version: 3,
        });
        assert_eq!(asked.based_on(&copy), None);
        // The same once a person kept the copy as a file of its own. Another file with such a first
        // version is one that the team made anew.
        copy.file.conflict_of = None;
        assert_eq!(asked.based_on(&copy), Some(1));
        copy.file.path = rules::project_file::conflict_path("a.md", "Ana", T0, |_| false);
        assert_eq!(asked.based_on(&copy), None);

        let its = versions_of(head, &[(4, Some("n1")), (1, Some("nn"))]);
        assert_eq!(asked.based_on(&its), Some(1));
        s.record_change(&change(&p, "a.md", Some("aa"), Some("ab")), T0)
            .unwrap();
        let mut late = asked;
        for _ in 0..2 {
            let before = s.file("f").unwrap();
            let err = s.count_again(&late, &its, false, T0);
            assert!(matches!(err, Err(StoreError::Refused(r)) if r.code == Code::Stale));
            assert_eq!(s.file("f").unwrap(), before);
            s.claim_write("f", "w-1").unwrap().unwrap();
            late = s.file("f").unwrap();
        }
    }

    /// The team has an earlier version of a file that is known as deleted here: it comes, whatever the
    /// numbers say. There is no text here that this could take away.
    #[test]
    fn a_file_known_as_deleted_that_the_team_has_is_fetched() {
        let mut s = store();
        let p = team_project(&mut s);
        pulled_at(&mut s, &p, "f", 4, "aa");
        s.record_head(&p, &view("f", "a.md", 5, None), false)
            .unwrap();
        s.pulled("f", 5, None, None, None, T0).unwrap();
        let asked = s.file("f").unwrap();
        let head = view("f", "a.md", 1, Some("nn"));
        let seen = s.record_head(&p, &head, false).unwrap();
        assert_eq!(seen, HeadSeen::Earlier(asked.clone()));
        let its = versions_of(head, &[(0, Some("nn"))]);
        let seen = s.count_again(&asked, &its, false, T0).unwrap();
        let r = s.file("f").unwrap();
        assert_eq!((r.base_version, r.head_version), (0, 1));
        assert_eq!(seen, HeadSeen::Fetch(r));
    }

    /// The team took a write and cleared the file before the answer came: the row is as if the answer
    /// had come first, on whatever version the write went, also when a version was heard of meanwhile.
    #[test]
    fn a_write_of_a_file_that_the_team_cleared_since_is_settled() {
        let path = "personal/a.md";
        for (had, heard, held) in [
            (0, false, false),
            (2, false, false),
            (2, true, false),
            (0, false, true),
        ] {
            let mut s = store();
            let p = team_project(&mut s);
            if had > 0 {
                s.record_head(&p, &view("f", path, had, Some("aa")), false)
                    .unwrap();
                s.pulled("f", had, Some("aa"), Some(&stat("aa")), None, T0)
                    .unwrap();
            }
            let seen = (had > 0).then_some("aa");
            let id = s
                .record_change(&change(&p, path, seen, Some("ab")), T0)
                .unwrap()
                .id;
            s.claim_write(&id, "w-1").unwrap().unwrap();
            if held {
                let mut too_big = change(&p, path, Some("ab"), Some("ac"));
                too_big.content = Some(DiskStat {
                    sha256: None,
                    size: TOP_FILE_BYTES + 1,
                    ..stat("ac")
                });
                s.record_change(&too_big, T0).unwrap();
            }
            if heard {
                s.record_head(&p, &view(&id, path, had + 1, Some("ab")), false)
                    .unwrap();
            }
            let mut its = view(&id, path, had + 1, Some("ab"));
            its.status = FileStatus::Gone.into();
            let r = accepted(&mut s, "w-1", &its).unwrap();
            let why = format!("{had} {heard} {held}: {r:?}");
            assert_eq!(
                (r.base_version, r.head_version),
                (had + 1, had + 1),
                "{why}"
            );
            assert_eq!(r.base_sha256.as_deref(), Some("ab"), "{why}");
            assert!(
                r.on_disk && !r.head_deleted && r.write_id.is_none(),
                "{why}"
            );
            let want = match held {
                true => FileSync::HeldBack,
                false => FileSync::Synced,
            };
            assert_eq!(r.sync, want, "{why}");
            // The list names it as before: nothing to do.
            let seen = s.record_head(&p, &its, false).unwrap();
            let nothing = matches!(seen, HeadSeen::Current(_) | HeadSeen::Later(_));
            assert!(nothing, "{why}: {seen:?}");
            assert!(s.file(&id).unwrap().on_disk);
        }
    }

    /// The team says that it has no file of the row: nothing is waited for, and what is here stays. A
    /// row that changed since it was read, or whose write is on its way, says something else by now.
    #[test]
    fn a_row_whose_file_the_team_has_no_more_waits_for_nothing() {
        for had in [false, true] {
            let mut s = store();
            let p = team_project(&mut s);
            if had {
                pulled_at(&mut s, &p, "f", 2, "aa");
            }
            s.record_head(&p, &view("f", "a.md", 3, Some("bb")), false)
                .unwrap();
            let asked = s.file("f").unwrap();
            s.team_has_none(&asked).unwrap();
            let r = s.file("f").unwrap();
            let base = if had { 2 } else { 0 };
            assert_eq!((r.base_version, r.head_version), (base, base));
            assert_eq!((r.sync, r.on_disk), (FileSync::Synced, had));
            let is_stale = |done: Result<()>| matches!(done, Err(StoreError::Refused(r)) if r.code == Code::Stale);
            assert!(is_stale(s.team_has_none(&asked)));
            assert_eq!(s.file("f").unwrap(), r);
            if had {
                s.record_change(&change(&p, "a.md", Some("aa"), Some("ab")), T0)
                    .unwrap();
                s.claim_write("f", "w-1").unwrap().unwrap();
                let sending = s.file("f").unwrap();
                assert!(is_stale(s.team_has_none(&sending)));
            }
        }
    }

    /// The answer to a write can come after another process of this machine heard of a later version:
    /// that one is still to fetch.
    #[test]
    fn a_version_heard_of_before_a_writes_answer_stays() {
        let mut s = store();
        let p = team_project(&mut s);
        pulled_at(&mut s, &p, "f", 4, "aa");
        s.record_change(&change(&p, "a.md", Some("aa"), Some("ab")), T0)
            .unwrap();
        s.claim_write("f", "w-1").unwrap().unwrap();
        s.record_head(&p, &view("f", "a.md", 6, Some("cc")), false)
            .unwrap();
        let r = accepted(&mut s, "w-1", &view("f", "a.md", 5, Some("ab"))).unwrap();
        assert_eq!((r.base_version, r.head_version), (5, 6));
        assert_eq!(r.head_sha256.as_deref(), Some("cc"));
    }

    /// A conflict that isn't in place yet ends with what the team has at the path by then: a later
    /// version of the file, its delete, or the file made there after that.
    #[test]
    fn a_conflict_that_waits_hears_of_what_the_team_does_next() {
        let seq = |mut v: ProjectFileView, seq| {
            v.seq = seq;
            v
        };
        let mut s = store();
        let p = team_project(&mut s);
        let mine = s
            .record_change(&change(&p, "a.md", None, Some("aa")), T0)
            .unwrap();
        let team = |version, sha| view("f-team", "a.md", version, sha);
        let copy = met(&mut s, &p, "a.md", &seq(team(3, Some("tt")), 10));
        let ends_with = |s: &mut Store| {
            let answer = s.file(&mine.id).unwrap().answer.unwrap();
            let body: ErrorBody = serde_json::from_str(&answer).unwrap();
            let Some(Current::ProjectFile(now)) = body.current else {
                panic!("a file");
            };
            assert_eq!(now.conflict_copy.as_ref(), Some(&copy));
            (now.file.id.as_str().to_owned(), now.file.version)
        };
        let new = |id| view(id, "a.md", 1, Some("nn"));
        for (heard, want) in [
            // The version it met, an older file that was deleted, and one from before it: nothing.
            (seq(team(3, Some("tt")), 10), ("f-team", 3)),
            (seq(view("f-old", "a.md", 9, None), 11), ("f-team", 3)),
            (seq(new("f-before"), 9), ("f-team", 3)),
            (seq(team(4, Some("uu")), 12), ("f-team", 4)),
            (seq(team(5, None), 13), ("f-team", 5)),
            (seq(new("f-new"), 14), ("f-new", 1)),
        ] {
            let seen = s.record_head(&p, &heard, false).unwrap();
            assert!(matches!(seen, HeadSeen::PathTaken(ref r) if r.id == mine.id));
            let (id, version) = ends_with(&mut s);
            assert_eq!((id.as_str(), version), want);
        }
        let placed = s.conflict_placed(&mine.id, &copy, true).unwrap();
        assert_eq!((placed.id.as_str(), placed.base_version), ("f-new", 1));
        assert_eq!(placed.disk_sha256.as_deref(), Some("nn"));
        assert_eq!((placed.sync, placed.head_version), (FileSync::Synced, 1));
    }

    /// The same, when the team's file has a row here too, with nothing of it in the folder: the two
    /// are one row then, with the history of both. One that is here keeps its id.
    #[test]
    fn a_file_under_an_id_of_its_own_takes_the_place_of_the_teams_row() {
        for (deleted, here) in [(false, false), (true, false), (false, true)] {
            let mut s = store();
            let p = team_project(&mut s);
            let team = |version, sha| view("f-team", "a.md", version, sha);
            s.record_head(&p, &team(3, Some("t3")), false).unwrap();
            if here {
                s.pulled("f-team", 3, Some("t3"), Some(&stat("t3")), None, T0)
                    .unwrap();
            }
            // As an earlier rondun could leave it: the other file that the path has here.
            s.conn()
                .execute_batch(
                    "INSERT INTO project_files (id, project_id, path, path_key, personal, disk,
                       disk_sha256, disk_size, disk_mtime_ns, base_version, base_sha256,
                       head_version, head_sha256, sync, held, plan_of_session, changed_at)
                     SELECT 'f-own', project_id, path, path_key, 0, 'present', 'o2', 3, 5, 2, 'o2',
                       2, 'o2', CASE disk WHEN 'gone' THEN 'synced' ELSE 'held_back' END,
                       CASE disk WHEN 'gone' THEN NULL ELSE 'bad_name' END, 's-1', 1
                       FROM project_files WHERE id = 'f-team';
                     INSERT INTO project_file_versions (file_id, n, kind, sha256, size, at, made_by)
                       VALUES ('f-own', 1, 'write', 'o1', 3, 1, 'folder'),
                              ('f-own', 2, 'write', 'o2', 3, 1, 'team');
                     INSERT INTO project_file_versions (file_id, n, kind, sha256, size, at, made_by)
                       SELECT 'f-team', 7, 'write', 't1', 3, 1, 'team';",
                )
                .unwrap();
            let next = if deleted {
                team(4, None)
            } else {
                team(4, Some("t4"))
            };
            let seen = s.record_head(&p, &next, false).unwrap();
            let seen = match seen {
                HeadSeen::MaybeThis(r) => {
                    assert_eq!((r.id.as_str(), deleted), ("f-own", true));
                    // Heard of all the same.
                    assert_eq!(s.file("f-team").unwrap().head_version, 4);
                    s.record_head_of(&p, &next, false, "f-own").unwrap()
                }
                seen => seen,
            };
            if here {
                assert!(matches!(seen, HeadSeen::Fetch(ref r) if r.base_version == 3));
                assert_eq!(s.file("f-own").unwrap().base_version, 2);
                continue;
            }
            assert!(s.file("f-own").is_err(), "one row");
            let r = s.file_at(&p, "a.md").unwrap().unwrap();
            assert_eq!((r.id.as_str(), r.on_disk), ("f-team", true));
            assert_eq!((r.base_version, r.head_version), (2, 4));
            assert_eq!(r.plan_of_session.as_deref(), Some("s-1"));
            assert_eq!(matches!(seen, HeadSeen::Remove(_)), deleted, "{seen:?}");
            assert_eq!(matches!(seen, HeadSeen::Fetch(_)), !deleted, "{seen:?}");
            let history = s.versions("f-team").unwrap();
            let history: Vec<_> = history.iter().filter_map(|v| v.sha256.as_deref()).collect();
            assert_eq!(history, ["o2", "o1", "t1"], "newest first");
        }
    }

    /// Of two files here that were at a path, the one that the team has there is the path's: what is
    /// saved there next is an edit of that one.
    #[test]
    fn a_save_at_a_path_is_of_the_file_that_the_team_has_there() {
        let mut s = store();
        let p = team_project(&mut s);
        pulled_at(&mut s, &p, "f-old", 1, "aa");
        s.record_head(&p, &view("f-old", "a.md", 2, None), false)
            .unwrap();
        // Removed here only after the new one was made.
        let mut new = view("f-new", "a.md", 1, Some("nn"));
        new.changed_at = api::Time(T0.0 - 5);
        s.pulled("f-old", 2, None, None, None, T0).unwrap();
        s.record_head(&p, &new, false).unwrap();
        assert_eq!(s.file_at(&p, "a.md").unwrap().unwrap().id, "f-new");
        let r = s.record_change(&change(&p, "a.md", None, Some("ab")), T0);
        assert_eq!(r.unwrap().id, "f-new");
    }

    /// A write on its way names the file by the id it has here: its answer says what becomes of it.
    #[test]
    fn a_file_whose_write_is_on_its_way_keeps_its_id() {
        let mut s = store();
        let p = team_project(&mut s);
        s.record_head(&p, &view("f-own", "a.md", 2, Some("aa")), false)
            .unwrap();
        s.pulled("f-own", 2, Some("aa"), Some(&stat("aa")), None, T0)
            .unwrap();
        s.record_change(&change(&p, "a.md", Some("aa"), Some("ab")), T0)
            .unwrap();
        s.claim_write("f-own", "w-1").unwrap().unwrap();
        let seen = s
            .record_head(&p, &view("f-team", "a.md", 4, Some("bb")), false)
            .unwrap();
        assert!(matches!(seen, HeadSeen::PathTaken(ref r) if r.id == "f-own"));
    }

    /// The team deleted the file that is here and made another one at its path.
    #[test]
    fn another_file_of_the_team_waits_for_the_deleted_one_to_go() {
        let mut s = store();
        let p = team_project(&mut s);
        s.record_head(&p, &view("f-old", "a.md", 1, Some("aa")), false)
            .unwrap();
        s.pulled("f-old", 1, Some("aa"), Some(&stat("aa")), None, T0)
            .unwrap();
        s.record_head(&p, &view("f-old", "a.md", 2, None), false)
            .unwrap();
        let new = view("f-new", "a.md", 3, Some("nn"));
        let seen = s.record_head(&p, &new, false).unwrap();
        assert!(matches!(seen, HeadSeen::PathLeaves(ref r) if r.id == "f-old"));
        // An edit of the deleted one is sent, and what it is then the answer says. It is waited for
        // only once it is on its way.
        s.record_change(&change(&p, "a.md", Some("aa"), Some("ab")), T0)
            .unwrap();
        let seen = s.record_head(&p, &new, false).unwrap();
        assert!(matches!(seen, HeadSeen::PathTaken(_)), "{seen:?}");
        s.claim_write("f-old", "w-1").unwrap().unwrap();
        let seen = s.record_head(&p, &new, false).unwrap();
        assert!(matches!(seen, HeadSeen::PathLeaves(_)), "{seen:?}");
        // The team had taken the edit before it deleted the file.
        let r = accepted(&mut s, "w-1", &view("f-old", "a.md", 3, None)).unwrap();
        assert_eq!((r.base_version, r.head_deleted), (2, true));
        let seen = s.record_head(&p, &new, false).unwrap();
        assert!(matches!(seen, HeadSeen::PathLeaves(_)), "{seen:?}");
        s.pulled("f-old", 3, None, None, None, T0).unwrap();
        let seen = s.record_head(&p, &new, false).unwrap();
        assert!(matches!(seen, HeadSeen::Fetch(ref r) if r.id == "f-new"));
    }

    #[test]
    fn a_copy_kept_as_a_file_of_its_own_loses_its_link_with_no_new_version() {
        let mut s = store();
        let p = team_project(&mut s);
        s.record_head(&p, &view("f-1", "a.md", 1, Some("aa")), false)
            .unwrap();
        let mut copy = view("f-copy", "a (conflict).md", 1, Some("bb"));
        copy.conflict_of = Some(api::project::ConflictOf {
            file: api::ProjectFileId::new("f-1"),
            path: "a.md".into(),
            base_version: 1,
        });
        s.record_head(&p, &copy, false).unwrap();
        s.pulled("f-copy", 1, Some("bb"), Some(&stat("bb")), None, T0)
            .unwrap();
        assert_eq!(
            s.file("f-copy").unwrap().conflict_of.as_deref(),
            Some("f-1")
        );
        // An older view says nothing new.
        let mut kept = copy.clone();
        kept.conflict_of = None;
        kept.version = 0;
        s.record_head(&p, &kept, false).unwrap();
        assert_eq!(
            s.file("f-copy").unwrap().conflict_of.as_deref(),
            Some("f-1")
        );
        // Kept: the same version, no link.
        kept.version = 1;
        let seen = s.record_head(&p, &kept, false).unwrap();
        assert!(matches!(seen, HeadSeen::Current(_)), "{seen:?}");
        let f = s.file("f-copy").unwrap();
        assert_eq!(
            (f.conflict_of, f.head_version, f.sync),
            (None, 1, FileSync::Synced)
        );
    }

    /// Item #42 of `repo`, and a session of this machine that holds it.
    fn item_and_session(s: &mut Store) -> (String, String) {
        let r = repo(s);
        s.conn()
            .execute_batch(&format!(
                "INSERT INTO items (id, repository_id, source, number, title, tracker_updated_at,
                   created_at) VALUES ('i-42', '{r}', 'github', 42, 'Add CSV export', 1, 1);
                 INSERT INTO items (id, repository_id, source, number, title, tracker_updated_at,
                   created_at) VALUES ('i-7', '{r}', 'github', 7, 'Other work', 1, 1);
                 INSERT INTO sessions (id, repository_id, agent, external_id, machine_id, state,
                   started_at, last_event_at, last_event_seq, fresh_until)
                   VALUES ('sess-here', '{r}', 'codex', 'c-1', 'm', 'working', 1, 1, 1, 1);
                 INSERT INTO claims (id, item_id, session_id, lease_until, created_at)
                   VALUES ('cl-1', 'i-42', 'sess-here', 1, 1);",
                r = r.id
            ))
            .unwrap();
        ("i-42".into(), "sess-here".into())
    }

    fn paths(rows: &[FileRow]) -> Vec<&str> {
        rows.iter().map(|f| f.path.as_str()).collect()
    }

    #[test]
    fn a_plan_is_found_by_the_item_its_session_worked_on_here_or_on_another_machine() {
        let mut s = store();
        let p = team_project(&mut s);
        let (item, here) = item_and_session(&mut s);
        assert_eq!(s.item_plans(&p, &item).unwrap(), vec![]);
        // Saved here, by the session that holds the item.
        let mine = DiskChange {
            made_by: VersionSource::Plan,
            session: Some(here.clone()),
            ..change(
                &p,
                "personal/plans/2026-12-13-42-add-csv-export.md",
                None,
                Some("aa"),
            )
        };
        let row = s.record_change(&mine, T0).unwrap();
        s.set_session_plan_file(&here, &row.id).unwrap();
        // The same session's other file isn't a plan.
        s.record_change(
            &DiskChange {
                made_by: VersionSource::Tool,
                session: Some(here.clone()),
                ..change(&p, "notes/csv.md", None, Some("ab"))
            },
            T0,
        )
        .unwrap();
        assert_eq!(
            paths(&s.item_plans(&p, &item).unwrap()),
            ["personal/plans/2026-12-13-42-add-csv-export.md"]
        );
        // Pulled from the team: the plan of a session of another machine. Found once this
        // machine knows that session worked on the item: a takeover from it.
        let theirs = view(
            "f-b",
            "personal/plans/2026-12-14-42-add-csv-export.md",
            1,
            Some("bb"),
        );
        assert!(matches!(
            s.record_head(&p, &theirs, false).unwrap(),
            HeadSeen::Fetch(_)
        ));
        s.pulled(
            "f-b",
            1,
            Some("bb"),
            Some(&stat("bb")),
            Some("sess-there"),
            T0 + Millis(10),
        )
        .unwrap();
        assert_eq!(s.item_plans(&p, &item).unwrap().len(), 1);
        s.conn()
            .execute(
                "INSERT INTO takeovers (id, item_id, from_session, on_server, reason, state,
                   offered_at, offered_until)
                 VALUES ('t-1', 'i-42', 'sess-there', 1, 'person', 'offered', 1, 2)",
                [],
            )
            .unwrap();
        assert_eq!(
            paths(&s.item_plans(&p, &item).unwrap()),
            [
                "personal/plans/2026-12-14-42-add-csv-export.md",
                "personal/plans/2026-12-13-42-add-csv-export.md"
            ],
            "newest first"
        );
        // Or the team's board shows the session on the item.
        let board_plan = view("f-c", "personal/plans/2026-12-15-c.md", 1, Some("cc"));
        s.record_head(&p, &board_plan, false).unwrap();
        s.pulled(
            "f-c",
            1,
            Some("cc"),
            Some(&stat("cc")),
            Some("sess-board"),
            T0,
        )
        .unwrap();
        assert_eq!(s.item_plans(&p, &item).unwrap().len(), 2);
        let r = repo(&mut s);
        s.conn()
            .execute(
                "INSERT INTO team_copies (repository_id, last_seq, as_of, board)
                 VALUES (?1, 1, 1, '{\"sessions\":[{\"id\":\"sess-board\",\"item\":\"i-42\"}]}')",
                [&r.id],
            )
            .unwrap();
        assert_eq!(s.item_plans(&p, &item).unwrap().len(), 3);
        // Another item has none of them.
        assert_eq!(s.item_plans(&p, "i-7").unwrap(), vec![]);
    }

    #[test]
    fn recent_files_are_the_files_on_disk_newest_first_and_never_held_back() {
        let mut s = store();
        let p = team_project(&mut s);
        for (i, path) in ["a.md", "b.md", "c.md"].iter().enumerate() {
            s.record_change(
                &change(&p, path, None, Some(&format!("{i}{i}"))),
                T0 + Millis(i as i64),
            )
            .unwrap();
        }
        // A secret, held back; and a file that is gone.
        let secret = s
            .record_change(&change(&p, "secret.env", None, Some("ee")), T0 + Millis(9))
            .unwrap();
        s.conn()
            .execute(
                "UPDATE project_files SET sync = 'held_back', held = 'secret' WHERE id = ?1",
                [&secret.id],
            )
            .unwrap();
        s.record_change(&change(&p, "a.md", Some("00"), None), T0 + Millis(8))
            .unwrap();
        assert_eq!(paths(&s.recent_files(&p, 5).unwrap()), ["c.md", "b.md"]);
        assert_eq!(paths(&s.recent_files(&p, 1).unwrap()), ["c.md"]);
    }

    #[test]
    fn a_plan_is_found_by_the_item_its_file_names_on_a_machine_that_never_saw_its_session() {
        let mut s = store();
        let p = team_project(&mut s);
        let r = repo(&mut s);
        let item = s.add_issue(&r.id, 42, "Add CSV export", T0).unwrap();
        // Pulled from the team, made by a session this machine never heard of.
        let path = "personal/plans/2026-12-13-42-add-csv-export.md";
        s.record_head(&p, &view("f-a", path, 1, Some("aa")), false)
            .unwrap();
        s.pulled(
            "f-a",
            1,
            Some("aa"),
            Some(&stat("aa")),
            Some("sess-cloud"),
            T0,
        )
        .unwrap();
        assert_eq!(paths(&s.plans_to_read(&p).unwrap()), [path]);
        assert_eq!(s.item_plans(&p, &item).unwrap(), vec![]);
        // Its item, read from the file, is kept with the content it was read from.
        assert!(s.note_plan_item("f-a", "aa", Some("#42")).unwrap());
        assert_eq!(s.plans_to_read(&p).unwrap(), vec![]);
        assert_eq!(paths(&s.item_plans(&p, &item).unwrap()), [path]);
        // A read of a content no longer on disk is refused.
        assert!(!s.note_plan_item("f-a", "zz", Some("#7")).unwrap());
        // The person edits it: the old read no longer counts until the file is read again.
        s.record_change(&change(&p, path, Some("aa"), Some("ab")), T0)
            .unwrap();
        assert_eq!(s.item_plans(&p, &item).unwrap(), vec![]);
        assert_eq!(paths(&s.plans_to_read(&p).unwrap()), [path]);
        assert!(s.note_plan_item("f-a", "ab", Some("#42")).unwrap());
        assert_eq!(paths(&s.item_plans(&p, &item).unwrap()), [path]);
        // A plan that names no item is read once, and found for none.
        s.record_change(
            &change(
                &p,
                "personal/plans/2026-12-13-s-ab12cd.md",
                None,
                Some("bb"),
            ),
            T0,
        )
        .unwrap();
        let none = s.plans_to_read(&p).unwrap();
        assert_eq!(paths(&none), ["personal/plans/2026-12-13-s-ab12cd.md"]);
        assert!(s.note_plan_item(&none[0].id, "bb", None).unwrap());
        assert_eq!(s.plans_to_read(&p).unwrap(), vec![]);
        // A file outside the plans is never read for an item.
        s.record_change(&change(&p, "notes/42.md", None, Some("cc")), T0)
            .unwrap();
        assert_eq!(s.plans_to_read(&p).unwrap(), vec![]);
        // Another item with the number 42 in another repository's... no: another number.
        let other = s.add_issue(&r.id, 7, "Other", T0).unwrap();
        assert_eq!(s.item_plans(&p, &other).unwrap(), vec![]);
    }
}
