//! One pass over a project (plan 07, 5.2): repair what a crash left, check the folder, scan it,
//! send what changed, fetch what the team changed. The project's lock is held per step and per
//! file, never across a network call; after each call the row and the disk are checked again
//! before anything changes.

use super::blobs::{Blobs, sha256_hex};
use super::push::{self, Sent, Wait};
use super::scan::{self, Depth, Finding, Known};
use super::{FilesError, folder_of, lock_project};
use crate::net::{Reply, Server};
use api::project::{
    ProjectChanges, ProjectFileContent, ProjectFileVersions, ProjectFileView, Projects,
};
use api::requests::One;
use api::{Current, ErrorBody};
use base64::Engine as _;
use rules::project::{FolderMove, FolderState, Follow, ProjectHomeMove, ProjectState};
use rules::project_file::{
    self as pf, FileStatus, FileSync, HeldBack, Place, SyncMove, VersionSource,
};
use rules::project_media::{self as pm, PreviewSize, PreviewState};
use rules::project_presence::{Presence, fetches_again_by_itself};
use rules::repository::Home;
use rules::{Code, Millis, Refusal};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;
use store::{DiskChange, DiskStat, FileRow, HeadSeen, ProjectRow, Store, WriteAnswer};

/// What one pass may do.
#[derive(Clone, Debug)]
pub struct PassOptions {
    /// Stop starting new work after this. What isn't done waits for the next pass.
    pub deadline: Instant,
    /// Whether a file missing from the folder is recorded as deleted. `false` in a sandbox:
    /// missing files are put back, and a missing folder is made again, with no person asked.
    pub record_deletes: bool,
    /// Whether to send, fetch, or both.
    pub push: bool,
    pub pull: bool,
    /// Files whose path starts with this go first when sending (`personal/plans/`).
    pub first: Option<String>,
    /// This machine only reads the project (a sandbox whose key reaches it through a shortcut):
    /// its files are fetched, and every change here is held back as `read_only`.
    pub read_only: bool,
    /// No pass may come after this one (a sandbox's turn or session end: the agent stopped):
    /// every file is read, even one changed a moment ago, which a pass otherwise leaves for the
    /// next.
    pub last: bool,
    /// A cloud sandbox's pass: a big file is never read, sent or fetched by itself
    /// (`rules::project_presence::sends_by_itself`, `fetches_by_itself`).
    pub sandbox: bool,
    /// The path of a file a person or an agent asked for (`rondun files get|put`): its bytes
    /// are read, sent and fetched in this pass even in a sandbox.
    pub asked: Option<String>,
    /// Told how far each big file's bytes are, as they go.
    pub progress: Option<super::presence::Progress>,
    /// How long one big file's bytes may go in this pass (but the file asked for, which has
    /// the pass's whole time): it goes on in the next pass from where it is, so one long
    /// transfer never holds up the other files and projects.
    pub transfer_time: std::time::Duration,
}

/// How long ago a file was written.
fn age_of(meta: &std::fs::Metadata) -> std::time::Duration {
    let written = meta.modified().ok();
    written.and_then(|m| m.elapsed().ok()).unwrap_or_default()
}

/// Whether a file is what a write of rondun that died half way left: a temporary file of
/// `platform::replace_file` (`.<name>.<pid>-<n>.tmp`) older than a minute.
pub(super) fn is_stray_temp(name: &str, meta: &std::fs::Metadata) -> bool {
    let number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let of_a_write = name
        .strip_prefix('.')
        .and_then(|n| n.strip_suffix(".tmp"))
        .and_then(|n| n.rsplit_once('.'))
        .and_then(|(_, tail)| tail.split_once('-'))
        .is_some_and(|(pid, n)| number(pid) && number(n));
    of_a_write && meta.is_file() && age_of(meta).as_secs() >= 60
}

/// A part file of a fetch or a put that no transfer owns is removed once untouched this long.
const STRAY_PART_AGE: std::time::Duration = std::time::Duration::from_secs(60 * 60);

/// How long one big file's bytes go in a core's pass, at most.
pub const TRANSFER_TIME: std::time::Duration = std::time::Duration::from_secs(8);

impl PassOptions {
    /// The core's pass: everything, with `budget` to spend.
    pub fn core(budget: std::time::Duration) -> PassOptions {
        PassOptions {
            deadline: Instant::now() + budget,
            record_deletes: true,
            push: true,
            pull: true,
            first: None,
            read_only: false,
            last: false,
            sandbox: false,
            asked: None,
            progress: None,
            transfer_time: TRANSFER_TIME,
        }
    }

    /// Whether this pass moves the bytes of the big file at `path`: always outside a sandbox;
    /// in one, only the file asked for.
    fn moves_big(&self, path: &str) -> bool {
        !self.sandbox || self.asked.as_deref() == Some(path)
    }
}

/// What one pass did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PassReport {
    /// Files the scan looked at.
    pub scanned: usize,
    /// Changes the scan recorded.
    pub changed: usize,
    /// Writes and deletes the server stored.
    pub sent: usize,
    /// Files put in place (or removed) from the team's versions.
    pub fetched: usize,
    /// Conflict copies put in the folder.
    pub conflicts: usize,
    /// Files held back in this pass.
    pub held_back: usize,
    /// Work left for the next pass: the deadline came, or a file waits.
    pub left: usize,
    /// The deadline came before the pass was through: what it would have done next waits.
    pub late: bool,
    /// Why the pass stopped early, or sending stopped for the whole project.
    pub stopped: Option<Refusal>,
    /// The program stopped in the middle of the pass ([`FilesError::CutShort`]): no error, and
    /// nothing is written down for it.
    pub cut_short: bool,
    /// The error that ended the pass, if one did. The project then reads as stopped
    /// (`ProjectRow.stopped`) until a pass runs through.
    pub failed: Option<PassFailure>,
    /// Files left for a later pass because of something about that file alone (a refusal of
    /// the server for it, a disk that refused it), each with why. The pass went on with the
    /// others.
    pub skipped: Vec<PassFailure>,
}

/// An error that ended a pass, and the file it was at.
#[derive(Clone, Debug, PartialEq)]
pub struct PassFailure {
    pub path: Option<String>,
    pub why: Refusal,
}

impl PassFailure {
    /// What the project's `stopped` says: the file first, when there is one.
    pub fn refusal(&self) -> Refusal {
        match &self.path {
            Some(path) => {
                Refusal::with_message(self.why.code, format!("{path}: {}", self.why.message))
            }
            None => self.why.clone(),
        }
    }
}

/// Whether sending stopped because the team's storage is full: it is tried again once an hour.
/// Any other stop is an error, tried again at every pass.
fn quota_stopped(p: &ProjectRow) -> bool {
    p.stopped
        .as_ref()
        .and_then(|s| s.get("code"))
        .and_then(|c| c.as_str())
        .and_then(<Code as rules::ClosedList>::parse)
        == Some(Code::QuotaFull)
}

/// When each project last had a scan that read every file (once an hour, 5.3). Kept in memory:
/// after a start the first scan reads everything anyway.
static FULL_SCANS: Mutex<Option<HashMap<String, Instant>>> = Mutex::new(None);
/// When a project whose sending stopped (`quota_full`) last tried again.
static STOPPED_TRIES: Mutex<Option<HashMap<String, Instant>>> = Mutex::new(None);
/// How many pictures' previews one pass makes: each is a decode of up to 50 million pixels.
const PREVIEWS_PER_PASS: usize = 4;

/// How many previews of pictures not on this machine one pass fetches into the cache.
const PREVIEW_FETCHES_PER_PASS: usize = 8;

/// When a project's big files refused for the bucket's room last went again.
static BUCKET_TRIES: Mutex<Option<HashMap<String, Instant>>> = Mutex::new(None);

/// Whether a file's send is a delete: its claimed write carries no content, or, not claimed yet,
/// it is gone from the disk.
fn is_delete(f: &FileRow) -> bool {
    match f.write_id {
        Some(_) => f.write_sha256.is_none(),
        None => !f.on_disk,
    }
}

fn due(map: &Mutex<Option<HashMap<String, Instant>>>, project: &str, every: Millis) -> bool {
    let mut m = map.lock().unwrap_or_else(|e| e.into_inner());
    let m = m.get_or_insert_with(HashMap::new);
    let every = std::time::Duration::from_millis(every.0.max(0) as u64);
    match m.get(project) {
        Some(at) if at.elapsed() < every => false,
        _ => {
            m.insert(project.to_owned(), Instant::now());
            true
        }
    }
}

/// Runs one pass over `project`. Never fails: what went wrong is in `stopped`, and the next
/// pass starts again from what is recorded.
pub async fn pass(
    store: &mut Store,
    folders: &platform::Folders,
    project: &str,
    server: Option<&Server>,
    options: &PassOptions,
) -> PassReport {
    pass_with_list(store, folders, project, server, options, None).await
}

pub(crate) async fn pass_with_list(
    store: &mut Store,
    folders: &platform::Folders,
    project: &str,
    server: Option<&Server>,
    options: &PassOptions,
    list: Option<&Projects>,
) -> PassReport {
    let mut report = PassReport::default();
    let mut p = Pass {
        store,
        folders,
        server,
        options,
        report: &mut report,
        blobs: Blobs::new(folders),
        seq: None,
        at: None,
        team_projects: std::borrow::Cow::Borrowed(list.map_or(&[], |l| l.projects.as_slice())),
        project: project.to_owned(),
        elsewhere: Vec::new(),
    };
    let mut result = p.run(project).await;
    if result.is_ok()
        && let Some(left) = p.elsewhere.first()
    {
        // The rest went on; the person has to do something about this one.
        p.at = Some(left.path.clone());
        result = Err(left.why.clone().into());
    }
    let (at, project) = (p.at.take(), p.project.clone());
    match result {
        Ok(()) => {
            // A completed pass clears ordinary errors. Only send handles quota stops.
            if let Ok(row) = store.project(&project)
                && row.stopped.is_some()
                && !quota_stopped(&row)
            {
                let _ = store.set_stopped(&project, None);
            }
        }
        Err(FilesError::CutShort) => report.cut_short = true,
        Err(e) => {
            let failed = PassFailure {
                path: at,
                why: e.refusal(),
            };
            let _ = store.set_stopped(&project, Some(&failed.refusal()));
            report.stopped = Some(failed.why.clone());
            report.failed = Some(failed);
        }
    }
    report
}

struct Pass<'a> {
    store: &'a mut Store,
    folders: &'a platform::Folders,
    server: Option<&'a Server>,
    options: &'a PassOptions,
    report: &'a mut PassReport,
    blobs: Blobs,
    /// The project's newest change number, from the team's list of projects.
    seq: Option<i64>,
    /// The file the pass is working on, for the log when it fails.
    at: Option<String>,
    /// The team's projects, as `GET …/projects` listed them in this pass.
    team_projects: std::borrow::Cow<'a, [api::project::ProjectView]>,
    project: String,
    /// Files of this project that a join couldn't move into its folder yet.
    elsewhere: Vec<super::joined::Left>,
}

pub(crate) fn now() -> Millis {
    crate::daemon::system_now()
}

/// The file at `path` in `folder`, as the system wants it.
pub(crate) fn disk_path(folder: &Path, path: &str) -> PathBuf {
    platform::long_path(&folder.join(path))
}

/// The SHA-256 of a plain file on disk, `None` when there is none.
pub(crate) fn disk_sha(path: &Path) -> std::io::Result<Option<String>> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_file() => Ok(Some(sha256_hex(&std::fs::read(path)?))),
        Ok(_) => Ok(None),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Before the file at `at` gets a place in the folder of `project` that rondun chooses: that of the
/// file `path`, or one beside it. When that one waits for a person's yes, so does this
/// ([`Store::wait_along`]; `was` as there). A big file is known by its size: reading one takes long.
pub(super) fn wait_along(
    store: &mut Store,
    project: &str,
    path: &str,
    was: Option<&str>,
    at: &Path,
) -> Result<(), FilesError> {
    let size = at.symlink_metadata()?.len();
    let sha256 = if size > pf::MAX_FILE_BYTES as u64 {
        None
    } else {
        disk_sha(at)?
    };
    let content = (size as i64, sha256.as_deref());
    Ok(store.wait_along(project, path, was, &[content])?)
}

/// A free name in `folder` for what is at `path` there and has to make room.
pub(super) fn name_aside(folder: &Path, path: &str) -> String {
    let taken = |path: &str| folder.join(path).symlink_metadata().is_ok();
    pf::conflict_path(path, "this machine", now(), taken)
}

/// Moves the file `path` of `project` aside in `folder`, by a rename that never replaces another
/// file, and returns its new name. What waits for a person's yes waits there too.
pub(super) fn move_aside(
    store: &mut Store,
    project: &str,
    folder: &Path,
    path: &str,
) -> Result<String, FilesError> {
    let at = disk_path(folder, path);
    let aside = name_aside(folder, path);
    wait_along(store, project, path, None, &at)?;
    platform::move_file(&at, &disk_path(folder, &aside))?;
    Ok(aside)
}

pub(crate) fn stat_of(
    path: &Path,
    sha: Option<String>,
    executable: bool,
) -> std::io::Result<DiskStat> {
    let m = std::fs::symlink_metadata(path)?;
    Ok(DiskStat {
        sha256: sha,
        size: m.len() as i64,
        mtime_ns: scan::mtime_ns(&m),
        executable: platform::is_executable(&m).unwrap_or(executable),
    })
}

/// The size and date to note for the file at `at`, which was just written and holds `sha`. `None`:
/// somebody saved or removed it since. The size and date are theirs then, and noted with `sha` they
/// would hide that text from every look that goes by them.
pub(super) fn stat_of_written(
    at: &Path,
    sha: &str,
    executable: bool,
) -> std::io::Result<Option<DiskStat>> {
    let stat = match stat_of(at, Some(sha.to_owned()), executable) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        stat => stat?,
    };
    // Read after they were taken: what is saved from here on has another date.
    Ok((disk_sha(at)?.as_deref() == Some(sha)).then_some(stat))
}

/// Whether an answer to a share will never be another on a retry: every refusal (the 4xx that
/// are not "not now") and "not a member". A share that waits (no answer, a 5xx, 401 or 426)
/// is asked again at the next pass, as is one refused because the team's cloud ended.
fn share_refusal<T>(reply: Reply<T>) -> Option<Refusal> {
    match reply {
        // The team's cloud ended: the share waits until it is on again.
        Reply::Refused { body, .. } if crate::cloud_wait::is_cloud_ended(&body) => None,
        Reply::Refused { body, .. } | Reply::NotMember(body) => Some(refusal_of(&body)),
        Reply::Done { .. } | Reply::SignedOut | Reply::UpdateRequired(_) | Reply::NoAnswer(_) => {
            None
        }
    }
}

fn refusal_of(body: &ErrorBody) -> Refusal {
    let code = body.error.code.known().unwrap_or(Code::Internal);
    Refusal::with_message(code, body.error.message.clone())
}

fn wait_refusal(w: &Wait) -> Refusal {
    match w {
        Wait::SignedOut => Refusal::new(Code::SignedOut),
        Wait::UpdateRequired(b) | Wait::CloudEnded(b) => refusal_of(b),
        Wait::NoAnswer(m) => Refusal::with_message(Code::NoAnswer, m.clone()),
    }
}

/// A team version fetched for a file: its bytes, its number, whether it is executable, and the
/// agent session that wrote it, as the server says.
struct Pulled {
    bytes: Vec<u8>,
    version: i64,
    executable: bool,
    session: Option<String>,
}

/// The core's own follow decisions (plan 07, 3.9: a team project a repository here reaches is
/// followed, and one nothing here reaches any more is not), made for the person on this machine.
pub(super) fn this_machine() -> rules::actions::Actor {
    rules::actions::Actor {
        surface: rules::actions::Surface::Command,
        role: None,
        is_holders_person: true,
        is_sender: false,
    }
}

/// Whether a version's bytes are in the bucket: never read with `project_file`.
fn in_bucket(v: &ProjectFileView) -> bool {
    v.sha256.is_some()
        && (v.stored.as_ref().and_then(|s| s.place.known()) == Some(Place::Bucket)
            || v.size.is_some_and(|z| z > pf::MAX_FILE_BYTES as i64))
}

impl Pass<'_> {
    /// Something about one file alone went wrong: it waits for a later pass, with why, and the
    /// pass goes on with the others. A store that fails, and the program's stop, are the whole
    /// pass's.
    fn skip(&mut self, path: &str, e: FilesError) -> Result<(), FilesError> {
        if matches!(e, FilesError::Store(_) | FilesError::CutShort) {
            return Err(e);
        }
        self.report.left += 1;
        self.report.skipped.push(PassFailure {
            path: Some(path.to_owned()),
            why: e.refusal(),
        });
        Ok(())
    }

    /// How long the transfer of the file at `path` may go on now: its share of the pass, or the
    /// pass's whole time for the file asked for.
    fn moving(&self, path: &str) -> super::presence::Moving {
        let share = Instant::now() + self.options.transfer_time;
        let until = if self.options.asked.as_deref() == Some(path) {
            self.options.deadline
        } else {
            self.options.deadline.min(share)
        };
        super::presence::Moving {
            until,
            progress: self.options.progress,
        }
    }

    fn late(&mut self) -> bool {
        let late = Instant::now() >= self.options.deadline;
        self.report.late |= late;
        late
    }

    async fn run(&mut self, project: &str) -> Result<(), FilesError> {
        let p = self.store.project(project)?;
        if p.follow == Follow::Off {
            return Ok(());
        }
        let folder = folder_of(self.folders, &p);
        // 1. Repair.
        self.remove_stray_temps(&folder);
        if !self.options.sandbox {
            for old in super::joined::unfinished(self.store, self.folders, &p)? {
                // Its own folder first: when that is gone, a person decides, and nothing moves.
                if !self.check_folder(&p, &folder)? {
                    return Ok(());
                }
                let p = self.store.project(project)?;
                let left = super::joined::finish(self.store, self.folders, &p, &old)?;
                self.elsewhere.extend(left);
            }
        }
        // A new repository's project has no folder before it is known that its name stays.
        let waits = p.home == Home::Joining
            && !self.options.sandbox
            && super::joined::has_nothing_yet(self.store, &p, &folder)?;
        // The join goes by what the store says is in the folder, so it is looked at first: a file
        // the person moved out of the way is no longer in it.
        let joins = p.home == Home::Joining && self.server.is_some() && !waits;
        // So does the way back to the team: what is there by now waits for a person's yes.
        let team_has_it = self.is_in_a_team_again(&p);
        let looks_first = joins || team_has_it.is_some();
        let depth = team_has_it.is_some().then_some(Depth::Last);
        if looks_first
            && !(self.check_folder(&p, &folder)? && self.scan(&p, &folder, depth).await?)
        {
            return Ok(());
        }
        let p = match &team_has_it {
            Some(view) => {
                if self.store.back_in_team(view)? {
                    self.report.changed += 1;
                }
                self.store.project(project)?
            }
            None => p,
        };
        let p = self.join(p).await?;
        if p.id != project {
            // The files are the team project's now, under its id and maybe in its folder. This
            // pass was started for the old id: the team project's own pass goes on with them.
            self.report.changed += 1;
            return Ok(());
        }
        if waits
            && p.home == Home::Joining
            && super::mirror::is_looked_up(self.store, &p.id, now())?
        {
            return Ok(());
        }
        let p = self.leave_if_gone(p).await?;
        let p = self.refresh_repositories(p).await?;
        if p.home == Home::Leaving {
            self.clear_leaving(&p, &folder)?;
        }
        let p = self.store.project(project)?;
        // 2. The folder.
        self.at = None;
        if !self.check_folder(&p, &folder)? {
            return Ok(());
        }
        if !self.options.sandbox && super::joined::bring_late(self.store, self.folders, &p)? {
            self.report.changed += 1;
        }
        let p = self.store.project(project)?;
        let team = matches!(p.home, Home::Team) && self.server.is_some();
        if team {
            self.place_conflicts(&p, &folder).await?;
        }
        // 3. Scan.
        self.at = None;
        if !looks_first && !self.scan(&p, &folder, None).await? {
            return Ok(());
        }
        // 4. Send.
        if team && self.options.push {
            self.at = None;
            self.send(&p, &folder).await?;
        }
        // 5. Fetch.
        if team && self.options.pull {
            self.at = None;
            self.fetch(&p, &folder).await?;
        }
        // 6. Previews of pictures this machine has.
        if team && !self.options.sandbox && !self.options.read_only {
            self.at = None;
            self.make_previews(&p, &folder).await?;
        }
        // 7. The item each new or changed saved plan names, read from the file itself.
        self.at = None;
        super::find::read_plan_items(self.store, &self.blobs, &p.id)?;
        if team {
            self.store.set_project_times(&p.id, None, Some(now()))?;
        }
        Ok(())
    }

    // ---- 1. Repair ----

    /// Removes what writes that died half way left ([`is_stray_temp`]): the file each was meant to
    /// replace is whole. And part files of fetches and puts that nothing goes on with
    /// ([`STRAY_PART_AGE`]).
    ///
    /// While a file is replaced or removed, the old one has such a name for a moment, with the date
    /// it had ([`platform::replace_file_if`]). Whoever does that here has the project's lock. So
    /// what is found is removed under that lock, after one more look. While another program has it,
    /// this waits for the next pass.
    fn remove_stray_temps(&mut self, folder: &Path) {
        let mut found = Vec::new();
        stray_files(folder, 0, &self.parts_in_use(folder), &mut found);
        if found.is_empty() {
            return;
        }
        let at_once = std::time::Duration::ZERO;
        let locked = super::locked_within(self.store, self.folders, &self.project, at_once);
        let Ok((_lock, p)) = locked else {
            return;
        };
        // Joined another project meanwhile: its files are moved under that one's lock.
        if folder_of(self.folders, &p) != folder {
            return;
        }
        let in_use = self.parts_in_use(folder);
        for at in found {
            if is_stray_file(&at, &in_use) {
                let _ = std::fs::remove_file(&at);
            }
        }
    }

    /// Part files of fetches that go on in a later pass: kept.
    fn parts_in_use(&mut self, folder: &Path) -> HashSet<PathBuf> {
        self.store
            .transfers()
            .unwrap_or_default()
            .into_iter()
            .filter(|t| t.project_id == self.project)
            .map(|t| super::presence::part_path(&disk_path(folder, &t.path)))
            .collect()
    }

    /// A project on its way to a team (`joining`): the server is asked to keep it, through each
    /// of its repositories, or by itself when it has none. The answer may be a project a
    /// teammate made first: this machine's files then move to that id.
    async fn join(&mut self, p: ProjectRow) -> Result<ProjectRow, FilesError> {
        let (Home::Joining, Some(team), Some(server)) = (p.home, p.team_id.clone(), self.server)
        else {
            return Ok(p);
        };
        let own = self.store.project_repositories(&p.id)?;
        // Its repository is in a project of this team already: a share brings the files there.
        let there = self
            .store
            .now_in(&p.id)?
            .filter(|t| t.home == Home::Team && t.team_id.as_deref() == Some(team.as_str()));
        let to = there.map_or(p.id.clone(), |t| t.id);
        for repository in self.asks_for(&own, &p.id)? {
            let r = self.store.repository(&repository, now())?;
            // A repository still joining its team: asked once it has the team's id.
            let is_there = r.team_id.as_deref() == Some(team.as_str());
            let Some(team_repository) = r
                .team_repository_id
                .filter(|_| is_there || own.contains(&repository))
            else {
                continue;
            };
            // The team's answer is the project the repository has there, else this one from now on.
            let body = api::project::RepositoryProjectSet {
                project: api::ProjectId::new(&to),
                name: (to == p.id).then(|| p.name.clone()),
                seen: None,
            };
            let reply: Reply<One<api::project::RepositoryProject>> = server
                .route(
                    "repository_project_set",
                    &[&team, &team_repository],
                    None,
                    Some(&body),
                )
                .await;
            match reply {
                Reply::Done { answer, .. } => return self.joined(p, &answer.view),
                reply => match share_refusal(reply) {
                    Some(why) => return self.share_refused(&p.id, why),
                    None => return Ok(p),
                },
            }
        }
        if !own.is_empty() {
            return Ok(p);
        }
        let body = api::project::ProjectPut {
            name: p.name.clone(),
        };
        let reply: Reply<One<api::project::ProjectView>> = server
            .route("project", &[&team, &p.id], None, Some(&body))
            .await;
        match reply {
            Reply::Done { answer, .. } => {
                let joined = api::project::RepositoryProject {
                    project: answer.view,
                    shortcuts: Vec::new(),
                    attached_now: true,
                };
                self.joined(p, &joined)
            }
            reply => match share_refusal(reply) {
                Some(why) => self.share_refused(&p.id, why),
                None => Ok(p),
            },
        }
    }

    /// The repositories whose project says where the joining `project` goes: its own, then those
    /// that left it, each with the one it became.
    fn asks_for(&mut self, own: &[String], project: &str) -> Result<Vec<String>, FilesError> {
        let mut all: Vec<String> = Vec::new();
        for id in own.iter().cloned().chain(self.store.left_by(project)?) {
            let became = self.store.repository(&id, now())?.became;
            for id in [Some(id), became].into_iter().flatten() {
                if !all.contains(&id) {
                    all.push(id);
                }
            }
        }
        Ok(all)
    }

    /// The server answered the joining project `p` with the team's. When this machine keeps that
    /// one already and its folder is gone, a person decides about that folder first.
    fn joined(
        &mut self,
        p: ProjectRow,
        answer: &api::project::RepositoryProject,
    ) -> Result<ProjectRow, FilesError> {
        let team_id = answer.project.id.as_str();
        let kept = self.store.projects()?.into_iter().find(|k| k.id == team_id);
        if let Some(team) = kept.filter(|k| k.id != p.id)
            && !self.check_folder(&team, &folder_of(self.folders, &team))?
        {
            return Err(Refusal::with_message(
                Code::WrongState,
                format!(
                    "This project is {} on the team. The folder of {} on this computer needs a person's decision first: rondun files status.",
                    team.name, team.name
                ),
            )
            .into());
        }
        super::joined::join(self.store, self.folders, &p, answer)
    }

    /// The team refused the share: the project is this machine's again, and keeps why
    /// (`ProjectRow::share_refused`), in one write.
    fn share_refused(&mut self, project: &str, why: Refusal) -> Result<ProjectRow, FilesError> {
        let p = self.store.project_share_refused(project, &why)?;
        self.report.stopped = Some(why);
        Ok(p)
    }

    /// The project as the team's list has it, for one that is only this machine's here: the team
    /// has it, so it is the team's again ([`ProjectHomeMove::BackInTeam`]).
    fn is_in_a_team_again(&self, p: &ProjectRow) -> Option<api::project::ProjectView> {
        let is_it = |v: &&api::project::ProjectView| {
            v.id.as_str() == p.id && v.state.known() == Some(ProjectState::Active)
        };
        (p.home == Home::Machine && !self.options.sandbox)
            .then(|| self.team_projects.iter().find(is_it).cloned())
            .flatten()
    }

    /// The team no longer lists the project (it was deleted, or this person left): it moves to
    /// `leaving` (3.2).
    async fn leave_if_gone(&mut self, p: ProjectRow) -> Result<ProjectRow, FilesError> {
        let (Home::Team, Some(team), Some(server)) = (p.home, p.team_id.clone(), self.server)
        else {
            return Ok(p);
        };
        if self.options.sandbox {
            return self.learn_bucket(p, server, &team).await;
        }
        // A join can create a project after discovery. Confirm an absence before leaving.
        if !self.team_projects.iter().any(|v| v.id.as_str() == p.id) {
            let reply: Reply<One<Projects>> = server
                .route::<(), _>("projects", &[&team], None, None)
                .await;
            match reply {
                Reply::Done { answer, .. } => self.team_projects = answer.view.projects.into(),
                Reply::NotMember(_) => self.team_projects = Default::default(),
                _ => return Ok(p),
            }
        }
        let Some(v) = self.team_projects.iter().find(|v| v.id.as_str() == p.id) else {
            return Ok(self
                .store
                .project_home(&p.id, ProjectHomeMove::Leave, None)?);
        };
        self.seq = Some(v.seq);
        if self.store.set_project_bucket(&p.id, v.bucket.is_some())? {
            return Ok(self.store.project(&p.id)?);
        }
        Ok(p)
    }

    /// A sandbox's key can't list the team's projects: whether the project's server keeps big
    /// files is read from the project's own list, until it says it does.
    async fn learn_bucket(
        &mut self,
        p: ProjectRow,
        server: &Server,
        team: &str,
    ) -> Result<ProjectRow, FilesError> {
        if p.bucket {
            return Ok(p);
        }
        let reply: Reply<One<api::project::ProjectFiles>> = server
            .route::<(), _>("project_files", &[team, &p.id], None, None)
            .await;
        if let Reply::Done { answer, .. } = reply
            && self
                .store
                .set_project_bucket(&p.id, answer.view.project.bucket.is_some())?
        {
            return Ok(self.store.project(&p.id)?);
        }
        Ok(p)
    }

    /// What the server says of each team repository of this project (`GET …/repositories/{r}/
    /// project`, plan 07, 3.3, 3.4 and 3.9): its shortcuts, kept as the server's copy, each new
    /// one's source followed and each one that stopped its source no longer followed (when no
    /// repository here reaches it any more); and its project, which an admin may have changed:
    /// the repository then belongs to the new one, followed. No old file is ever sent to that one:
    /// this one stays the team's here, with its files, its folder and its name, as long as the
    /// team lists it ([`super::left`]). Only on a machine of a person: a sandbox keeps what its
    /// key's scope says.
    async fn refresh_repositories(&mut self, p: ProjectRow) -> Result<ProjectRow, FilesError> {
        let (Home::Team, Some(team), Some(server), true) = (
            p.home,
            p.team_id.clone(),
            self.server,
            self.options.record_deletes,
        ) else {
            return Ok(p);
        };
        let had = self.store.project_repositories(&p.id)?;
        if had.is_empty() {
            return Ok(p);
        }
        for repository in had {
            let row = self.store.repository(&repository, now())?;
            let Some(team_repository) = row
                .team_repository_id
                .filter(|_| row.team_id.as_deref() == Some(team.as_str()))
            else {
                continue;
            };
            let path = [team.as_str(), team_repository.as_str()];
            let mut reply: Reply<One<api::project::RepositoryProject>> = server
                .route::<(), _>("repository_project", &path, None, None)
                .await;
            if let Reply::Refused { body, .. } = &reply
                && body.error.code.known() == Some(Code::NotFound)
                && self.store.is_with_its_former(&repository, &p.id)?
            {
                // The team has it here under its other key: this is its project too.
                let body = api::project::RepositoryProjectSet {
                    project: api::ProjectId::new(&p.id),
                    name: None,
                    seen: None,
                };
                reply = server
                    .route("repository_project_set", &path, None, Some(&body))
                    .await;
            }
            let Reply::Done { answer, .. } = reply else {
                continue;
            };
            let answer = answer.view;
            let reached_before = self.reached_sources()?;
            self.store.save_shortcuts(&repository, &answer.shortcuts)?;
            if answer.project.id.as_str() != p.id {
                // An admin moved the repository to another project.
                self.follow(&answer.project)?;
                self.store.set_repository_project(
                    &repository,
                    answer.project.id.as_str(),
                    Some(&p.id),
                )?;
            }
            let reached_now = self.reached_sources()?;
            for id in reached_now.difference(&reached_before) {
                if let Some(view) = self
                    .team_projects
                    .iter()
                    .find(|v| v.id.as_str() == id)
                    .cloned()
                {
                    self.follow(&view)?;
                }
            }
            for id in reached_before.difference(&reached_now) {
                if let Ok(source) = self.store.project(id)
                    && source.follow == Follow::On
                    && source.home != Home::Machine
                    && self.store.project_repositories(id)?.is_empty()
                {
                    self.store.set_follow(id, Follow::Off, &this_machine())?;
                }
            }
        }
        Ok(self.store.project(&p.id)?)
    }

    /// The projects the repositories of this machine reach through an active shortcut.
    fn reached_sources(&mut self) -> Result<std::collections::BTreeSet<String>, FilesError> {
        let mut out = std::collections::BTreeSet::new();
        for r in self.store.repositories(now())? {
            for s in self.store.shortcuts(&r.id)? {
                if s.status == rules::project::ShortcutStatus::Active {
                    out.insert(s.source_project_id);
                }
            }
        }
        Ok(out)
    }

    /// A team project this machine keeps from now on: made with `on` the first time (3.9), and
    /// followed again if it was dropped because nothing here reached it.
    fn follow(&mut self, view: &api::project::ProjectView) -> Result<(), FilesError> {
        let folders = self.folders;
        let row = self
            .store
            .seen_project(view, &|name: &str| super::still_holds(folders, name))?;
        if row.follow == Follow::Off {
            self.store
                .set_follow(&row.id, Follow::On, &this_machine())?;
        }
        Ok(())
    }

    /// Leaving, exactly (3.2): a team file whose bytes are a version this machine had from the
    /// team is removed from disk; an edit never sent and every personal file stay. Then the
    /// project is this machine's. Safe to repeat.
    fn clear_leaving(&mut self, p: &ProjectRow, folder: &Path) -> Result<(), FilesError> {
        let _lock = lock_project(self.folders, &p.id)?;
        // What changed on disk since the last scan (the core may have been down) is recorded
        // first, however new: an edit stays as this machine's file, and a clean copy is only
        // what the row says it is.
        for f in self.store.files(&p.id)? {
            if !f.on_disk || f.sync != FileSync::Synced {
                continue;
            }
            self.at = Some(f.path.clone());
            let at = disk_path(folder, &f.path);
            if let Some(change) = self.big_change_of(p, &f, &at)? {
                match self.store.record_change(&change, now()) {
                    Ok(_) => self.report.changed += 1,
                    Err(store::StoreError::Refused(r)) if r.code == Code::Stale => {}
                    Err(e) => return Err(e.into()),
                }
                continue;
            }
            if f.disk_size.is_some_and(|z| z > pf::MAX_FILE_BYTES as i64) {
                continue;
            }
            let bytes = match std::fs::symlink_metadata(&at) {
                Ok(m) if m.is_file() => Some(std::fs::read(&at)?),
                Ok(_) => None,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(e.into()),
            };
            let content = match &bytes {
                Some(b) if Some(sha256_hex(b)) == f.disk_sha256 => continue,
                Some(b) => {
                    let sha = self.blobs.put(b)?;
                    Some(stat_of(&at, Some(sha), f.executable)?)
                }
                None => None,
            };
            let change = DiskChange {
                project: p.id.clone(),
                path: f.path.clone(),
                new_id: uuid::Uuid::new_v4().to_string(),
                content,
                seen: f.disk_sha256.clone(),
                made_by: VersionSource::Folder,
                session: None,
            };
            match self.store.record_change(&change, now()) {
                Ok(_) => self.report.changed += 1,
                // Recorded meanwhile by a tool: the row already says what is on disk.
                Err(store::StoreError::Refused(r)) if r.code == Code::Stale => {}
                Err(e) => return Err(e.into()),
            }
        }
        for f in self.store.files(&p.id)? {
            self.at = Some(f.path.clone());
            if f.personal || !f.on_disk || f.sync != FileSync::Synced {
                continue;
            }
            let at = disk_path(folder, &f.path);
            let now_sha = if f.disk_size.is_some_and(|z| z > pf::MAX_FILE_BYTES as i64) {
                // A big file is not read again: the first loop recorded any change.
                f.disk_sha256.clone().filter(|_| {
                    super::bucket::still(
                        &at,
                        f.disk_size.unwrap_or_default(),
                        f.disk_mtime_ns.unwrap_or_default(),
                    )
                })
            } else {
                disk_sha(&at)?
            };
            if now_sha.is_some() && now_sha == f.base_sha256 {
                std::fs::remove_file(&at)?;
                remove_empty_parents(folder, &at);
                self.store.record_change(
                    &DiskChange {
                        project: p.id.clone(),
                        path: f.path.clone(),
                        new_id: uuid::Uuid::new_v4().to_string(),
                        content: None,
                        seen: f.disk_sha256.clone(),
                        made_by: VersionSource::Team,
                        session: None,
                    },
                    now(),
                )?;
            }
        }
        // The store names the file it refuses for; no file of this loop is at fault.
        self.at = None;
        self.store
            .project_home(&p.id, ProjectHomeMove::LeftCleared, None)?;
        Ok(())
    }

    /// For a big file of a project that leaves: the change on disk since the last scan, read
    /// as a stream, or `None` when it is as the row says (or not big).
    fn big_change_of(
        &mut self,
        p: &ProjectRow,
        f: &FileRow,
        at: &Path,
    ) -> Result<Option<DiskChange>, FilesError> {
        if f.disk_size.is_none_or(|z| z <= pf::MAX_FILE_BYTES as i64) {
            return Ok(None);
        }
        let (size, mtime) = (
            f.disk_size.unwrap_or_default(),
            f.disk_mtime_ns.unwrap_or_default(),
        );
        if super::bucket::still(at, size, mtime) {
            return Ok(None);
        }
        let content = match std::fs::symlink_metadata(at) {
            Ok(m) if m.is_file() => {
                let sha = super::bucket::hash_file(at, m.len(), scan::mtime_ns(&m))?;
                Some(stat_of(at, sha, f.executable)?)
            }
            _ => None,
        };
        Ok(Some(DiskChange {
            project: p.id.clone(),
            path: f.path.clone(),
            new_id: uuid::Uuid::new_v4().to_string(),
            content,
            seen: f.disk_sha256.clone(),
            made_by: VersionSource::Folder,
            session: None,
        }))
    }

    // ---- 2. The folder (3.8) ----

    /// Whether the pass goes on. A folder never made is made now; a folder that went away
    /// stops the pass until a person decides, except in a sandbox, where it is put back.
    fn check_folder(&mut self, p: &ProjectRow, folder: &Path) -> Result<bool, FilesError> {
        let (_lock, p) = &super::locked(self.store, self.folders, &p.id)?;
        let look = super::look(self.store, p, folder)?;
        match (p.folder_state, look) {
            (FolderState::Ok, super::Look::Ours) => Ok(true),
            (FolderState::Ok, super::Look::Absent) => {
                super::make_folder(p, folder)?;
                Ok(true)
            }
            (FolderState::Missing, super::Look::Ours) => {
                self.store
                    .folder_move(&p.id, FolderMove::FoundAgain, FolderState::Missing)?;
                Ok(true)
            }
            (_, super::Look::Taken) => {
                if p.folder_state == FolderState::Ok {
                    self.store
                        .folder_move(&p.id, FolderMove::NotFound, FolderState::Ok)?;
                }
                self.report.stopped = Some(folder_refusal());
                Ok(false)
            }
            (state, _) if !self.options.record_deletes => {
                // A sandbox: nobody to ask, and nothing is ever deleted from here.
                super::make_folder(p, folder)?;
                let rows = self.store.files(&p.id)?;
                self.put_back(&rows, folder)?;
                if state != FolderState::Ok {
                    self.store.folder_move(&p.id, FolderMove::PutBack, state)?;
                }
                Ok(true)
            }
            (FolderState::Ok, _) => {
                self.store
                    .folder_move(&p.id, FolderMove::NotFound, FolderState::Ok)?;
                self.report.stopped = Some(folder_refusal());
                Ok(false)
            }
            _ => {
                self.report.stopped = Some(folder_refusal());
                Ok(false)
            }
        }
    }

    fn put_back(&mut self, rows: &[FileRow], folder: &Path) -> Result<usize, FilesError> {
        super::put_back(self.store, &self.blobs, rows, folder, now())
    }

    // ---- 3. Scan (5.3) ----

    /// `depth`: another one than this pass would take by itself.
    async fn scan(
        &mut self,
        p: &ProjectRow,
        folder: &Path,
        depth: Option<Depth>,
    ) -> Result<bool, FilesError> {
        let _lock = lock_project(self.folders, &p.id)?;
        // A Free cut short: finished before the scan, so the file's absence is never a delete.
        for f in self.store.files(&p.id)? {
            if f.presence == Some(Presence::Going) {
                self.at = Some(f.path.clone());
                super::presence::finish_free(self.store, folder, &f)?;
            }
        }
        let rows = self.store.files(&p.id)?;
        let waiting = self.store.waiting_files(&p.id)?;
        let elsewhere = |path: &str| self.elsewhere.iter().any(|left| left.path == path);
        let known: Vec<Known> = rows
            .iter()
            .filter(|f| f.on_disk && !elsewhere(&f.path))
            .map(|f| Known {
                id: f.id.clone(),
                path: f.path.clone(),
                present: true,
                size: f.disk_size,
                mtime_ns: f.disk_mtime_ns,
                sha256: f.disk_sha256.clone(),
                executable: f.executable,
                // A newer team version this machine is putting in place: finding its bytes on
                // disk finishes a fetch cut short after the file was replaced.
                // Only a clean file is fetched; any other goes to the server, which decides.
                incoming_sha256: (f.head_version > f.base_version
                    && !f.head_deleted
                    && (f.sync == FileSync::Synced
                        || (f.sync == FileSync::HeldBack && f.held == Some(HeldBack::ReadOnly))))
                .then(|| f.head_sha256.clone())
                .flatten(),
            })
            .collect();
        let depth = if let Some(depth) = depth {
            depth
        } else if self.options.last {
            Depth::Last
        } else if due(&FULL_SCANS, &p.id, pf::FULL_SCAN_EVERY) {
            Depth::Full
        } else {
            Depth::Quick
        };
        let big = scan::BigFiles {
            read: p.bucket,
            sandbox: self.options.sandbox,
            asked: self.options.asked.clone(),
            // A sandbox reads a big file only when asked, within the command's time. The core
            // reads each whole: a hash cut short would start again, and never end.
            until: self.options.sandbox.then_some(self.options.deadline),
        };
        let early = waiting.is_some();
        // Off the async threads: a big file's hash reads all of it.
        let found = {
            let (folder, known, blobs) = (folder.to_owned(), known.clone(), self.blobs.clone());
            let at = now();
            tokio::task::spawn_blocking(move || {
                scan::scan_with(&folder, &known, &blobs, depth, at, &big, early)
            })
            .await??
        };
        self.report.scanned += known.len().max(found.findings.len());
        if let Some(waiting) = &waiting {
            super::waits::beside(self.store, &p.id, &rows, waiting, &self.blobs, &found)?;
        }
        if found.many_gone {
            if self.options.record_deletes {
                self.store
                    .folder_move(&p.id, FolderMove::ManyGone, FolderState::Ok)?;
                self.report.stopped = Some(folder_refusal());
                return Ok(false);
            }
            self.put_back(&rows, folder)?;
        }
        for finding in found.findings {
            self.record(p, folder, &rows, finding)?;
        }
        for e in found.early {
            self.record_early(p, folder, &rows, waiting.as_ref(), e)?;
        }
        self.store.set_project_times(&p.id, Some(now()), None)?;
        Ok(true)
    }

    /// Another file still being written that holds what waits for a yes is written down now, so
    /// that what is saved in it next waits too. Any other is for the next scan.
    fn record_early(
        &mut self,
        p: &ProjectRow,
        folder: &Path,
        rows: &[FileRow],
        waiting: Option<&HashSet<String>>,
        e: scan::Early,
    ) -> Result<(), FilesError> {
        let row = rows.iter().find(|r| r.on_disk && r.path == e.path);
        let waits_already = row.is_some_and(|r| waiting.is_some_and(|w| w.contains(&r.id)));
        let sha256 = e.disk.sha256.as_deref();
        if waits_already || !self.store.content_waits(&p.id, e.disk.size, sha256)? {
            return Ok(());
        }
        if sha256.is_some() {
            self.blobs.put(&e.bytes)?;
        }
        let (path, seen, disk) = (e.path, e.seen, e.disk);
        self.record(p, folder, rows, Finding::Changed { path, seen, disk })
    }

    /// Writes down one thing a scan of `rows` found.
    fn record(
        &mut self,
        p: &ProjectRow,
        folder: &Path,
        rows: &[FileRow],
        finding: Finding,
    ) -> Result<(), FilesError> {
        let change = match finding {
            Finding::Changed { path, seen, disk } => DiskChange {
                project: p.id.clone(),
                path,
                new_id: uuid::Uuid::new_v4().to_string(),
                content: Some(DiskStat {
                    sha256: disk.sha256,
                    size: disk.size,
                    mtime_ns: disk.mtime_ns,
                    executable: disk.executable,
                }),
                seen,
                made_by: VersionSource::Folder,
                session: None,
            },
            Finding::Gone { id, path } => {
                let Some(row) = rows.iter().find(|r| r.id == id) else {
                    return Ok(());
                };
                if !self.options.record_deletes {
                    self.put_back(std::slice::from_ref(row), folder)?;
                    return Ok(());
                }
                DiskChange {
                    project: p.id.clone(),
                    path,
                    new_id: uuid::Uuid::new_v4().to_string(),
                    content: None,
                    seen: row.disk_sha256.clone(),
                    made_by: VersionSource::Folder,
                    session: None,
                }
            }
            Finding::FinishPull { id, disk } => {
                let row = self.store.file(&id)?;
                self.at = Some(row.path.clone());
                let stat = DiskStat {
                    sha256: disk.sha256.clone(),
                    size: disk.size,
                    mtime_ns: disk.mtime_ns,
                    executable: disk.executable,
                };
                self.store.pulled(
                    &id,
                    row.head_version,
                    disk.sha256.as_deref(),
                    Some(&stat),
                    None,
                    now(),
                )?;
                self.report.fetched += 1;
                return Ok(());
            }
        };
        self.at = Some(change.path.clone());
        match self.store.record_found(&change, now()) {
            Ok(row) => {
                self.report.changed += 1;
                if row.sync == FileSync::HeldBack {
                    self.report.held_back += 1;
                }
            }
            // A tool wrote the file since the rows were read: the next scan sees it.
            Err(store::StoreError::Refused(r)) if r.code == Code::Stale => {}
            Err(e) => return Err(e.into()),
        }
        Ok(())
    }

    // ---- 4. Send (5.5) ----

    async fn send(&mut self, p: &ProjectRow, folder: &Path) -> Result<(), FilesError> {
        let (Some(server), Some(team)) = (self.server, p.team_id.clone()) else {
            return Ok(());
        };
        // A project stopped `quota_full` still sends its deletes: a delete needs no room and is
        // how a person makes some. Only its writes wait for the hourly try.
        let writes_go = !quota_stopped(p) || due(&STOPPED_TRIES, &p.id, Millis::HOUR);
        if writes_go {
            // The writes a full project refused wait again: a refusal for room is not the
            // file's. At the hourly try the first write sent finds out whether there is room
            // now; a refusal stops the pass, so the others go on waiting, not refused.
            self.store.rearm_quota_refused(&p.id)?;
        }
        // Big files the team's bucket refused for room wait an hour, apart from the project's
        // stop: each was refused alone, and the others go on.
        if due(&BUCKET_TRIES, &p.id, Millis::HOUR) {
            self.store.rearm_bucket_refused(&p.id)?;
        }
        let files = self.store.files(&p.id)?;
        // A refused write can disappear before the next try. Once everything is synced,
        // there is no upload left to lift the stop. Check before filtering sandbox files.
        if quota_stopped(p)
            && files
                .iter()
                .all(|f| f.sync == FileSync::Synced && f.write_id.is_none())
        {
            self.store.end_quota_stop(&p.id)?;
            return Ok(());
        }
        let mut todo: Vec<FileRow> = files
            .into_iter()
            .filter(|f| {
                f.sync == FileSync::Pending
                    || (f.write_id.is_some() && f.sync != FileSync::Conflict)
            })
            // A big file goes from a sandbox only when asked for.
            .filter(|f| {
                let size = f.write_size.or(f.disk_size).unwrap_or(0).max(0) as u64;
                pf::place_for(size) == Place::Database || self.options.moves_big(&f.path)
            })
            .collect();
        let first = self.options.first.clone();
        // Deletes first: a write refused `quota_full` ends the pass, and must not keep back the
        // deletes queued behind it.
        todo.sort_by_key(|f| {
            let later = !first.as_deref().is_some_and(|pre| f.path.starts_with(pre));
            (!is_delete(f), f.write_id.is_none(), later, f.changed_at)
        });
        let mut sent = 0;
        for f in todo {
            if sent >= pf::SEND_PER_PASS || self.late() || (!writes_go && !is_delete(&f)) {
                self.report.left += 1;
                continue;
            }
            self.at = Some(f.path.clone());
            let Some(write) = self.claim(p, &f)? else {
                continue;
            };
            // The file came back on the disk since it was listed: a write after all.
            if !writes_go && write.sha256.is_some() {
                self.report.left += 1;
                continue;
            }
            sent += 1;
            let answer = match &write.sha256 {
                Some(sha) if write.size.is_some() => {
                    let session = self
                        .store
                        .versions(&write.file_id)?
                        .into_iter()
                        .find(|v| v.sha256.as_deref() == Some(sha.as_str()))
                        .and_then(|v| v.session_id);
                    let up = super::upload::Upload {
                        server,
                        team: &team,
                        project: &p.id,
                        folder,
                        write: &write,
                        session: session.as_deref(),
                        moving: self.moving(&write.path),
                    };
                    match up.send(self.store, now()).await {
                        Ok(super::upload::BigSent::Sent(sent)) => sent,
                        Ok(super::upload::BigSent::Dropped | super::upload::BigSent::Later) => {
                            self.report.left += 1;
                            continue;
                        }
                        Err(e) => {
                            self.skip(&write.path, e)?;
                            continue;
                        }
                    }
                }
                Some(sha) => {
                    let bytes = self.blobs.get(sha)?;
                    let session = self
                        .store
                        .versions(&write.file_id)?
                        .into_iter()
                        .find(|v| v.sha256.as_deref() == Some(sha.as_str()))
                        .and_then(|v| v.session_id);
                    let body = push::write_body(
                        &write.path,
                        write.base_version,
                        &bytes,
                        sha,
                        write.executable,
                        session.as_deref(),
                    );
                    push::sort_write(
                        server
                            .route(
                                "project_file_write",
                                &[&team, &p.id, &write.file_id, &write.write_id],
                                None,
                                Some(&body),
                            )
                            .await,
                    )
                }
                None => {
                    let body = push::delete_body(&write.write_id, write.base_version);
                    push::sort_delete(
                        server
                            .route(
                                "project_file_delete",
                                &[&team, &p.id, &write.file_id],
                                None,
                                Some(&body),
                            )
                            .await,
                    )
                }
            };
            if !self.settle(p, folder, &write, answer).await? {
                break;
            }
        }
        Ok(())
    }

    /// Checks a pending file before its first send and claims its write. A write already
    /// claimed is returned as it is, to be sent again byte for byte.
    fn claim(
        &mut self,
        p: &ProjectRow,
        f: &FileRow,
    ) -> Result<Option<store::PendingWrite>, FilesError> {
        let _lock = lock_project(self.folders, &p.id)?;
        let f = self.store.file(&f.id)?;
        if f.write_id.is_none() && f.sync == FileSync::Pending {
            if self.options.read_only {
                self.store.hold(&f.id, HeldBack::ReadOnly)?;
                self.report.held_back += 1;
                return Ok(None);
            }
            if f.disk_size.is_some_and(|z| z > pf::MAX_FILE_BYTES as i64) {
                // A big file's bytes aren't in the blob folder: its name is checked; the
                // store holds it back for its size when the server has no bucket.
                if let Some(why) = push::hold_back_by_name(&f.path) {
                    self.store.hold(&f.id, why)?;
                    self.report.held_back += 1;
                    return Ok(None);
                }
            } else if let Some(sha) = &f.disk_sha256 {
                let bytes = self.blobs.get(sha)?;
                if let Some(why) = push::hold_back(&f.path, &bytes, false) {
                    self.store.hold(&f.id, why)?;
                    self.report.held_back += 1;
                    return Ok(None);
                }
            }
        }
        Ok(self
            .store
            .claim_write(&f.id, &uuid::Uuid::new_v4().to_string())?)
    }

    /// Applies one answer. Returns whether sending goes on for this project.
    async fn settle(
        &mut self,
        p: &ProjectRow,
        folder: &Path,
        write: &store::PendingWrite,
        answer: Sent,
    ) -> Result<bool, FilesError> {
        match answer {
            Sent::Stored(stored) => {
                self.store.settle_write(
                    &write.write_id,
                    SyncMove::Accepted {
                        disk_is_what_was_sent: true,
                    },
                    &stored,
                )?;
                self.report.sent += 1;
                // A delete is taken even by a full project, so it says nothing about room for
                // writes. A stored write lets the other refused writes try again.
                if quota_stopped(p) {
                    if write.sha256.is_some() {
                        self.store.end_quota_stop(&p.id)?;
                    }
                } else if p.stopped.is_some() {
                    self.store.set_stopped(&p.id, None)?;
                }
            }
            Sent::Stale {
                body,
                copy: Some(_),
                ..
            } => {
                self.store.settle_write(
                    &write.write_id,
                    SyncMove::Stale,
                    &WriteAnswer::Refused(body),
                )?;
                let row = self.store.file(&write.file_id)?;
                if let Err(e) = self.place_conflict(p, folder, &row).await {
                    self.skip(&row.path, e)?;
                }
            }
            // A delete that met a newer edit: dropped; the fetch brings the team's file back.
            Sent::Stale {
                body, copy: None, ..
            } => {
                self.store.settle_write(
                    &write.write_id,
                    SyncMove::DeleteDropped {
                        disk_is_what_was_sent: true,
                    },
                    &WriteAnswer::Refused(body),
                )?;
            }
            Sent::FileGone => {
                self.store
                    .reissue_file(&write.file_id, &uuid::Uuid::new_v4().to_string())?;
            }
            // Refused for now, not for good: the stop's end sends it again.
            Sent::QuotaFull(body) => {
                self.store.settle_write(
                    &write.write_id,
                    SyncMove::Refused,
                    &WriteAnswer::Refused(body.clone()),
                )?;
                let why = refusal_of(&body);
                self.store.set_stopped(&p.id, Some(&why))?;
                self.report.stopped = Some(why);
                return Ok(false);
            }
            Sent::Refused(body) => {
                self.store.settle_write(
                    &write.write_id,
                    SyncMove::Refused,
                    &WriteAnswer::Refused(body),
                )?;
            }
            Sent::NotMember(body) => {
                self.store
                    .project_home(&p.id, ProjectHomeMove::Leave, None)?;
                self.report.stopped = Some(refusal_of(&body));
                return Ok(false);
            }
            Sent::Wait(w) => {
                self.report.stopped = Some(wait_refusal(&w));
                self.report.left += 1;
                return Ok(false);
            }
        }
        Ok(true)
    }

    // ---- Conflicts (3.7) ----

    async fn place_conflicts(&mut self, p: &ProjectRow, folder: &Path) -> Result<(), FilesError> {
        for f in self.store.files(&p.id)? {
            if f.sync == FileSync::Conflict {
                self.at = Some(f.path.clone());
                if let Err(e) = self.place_conflict(p, folder, &f).await {
                    self.skip(&f.path, e)?;
                }
            }
        }
        Ok(())
    }

    /// Whether the conflict `f` still ends as it was read: the team can have gone on since, which
    /// its answer then says ([`Store::record_head`]). Ask under the project's lock, before the
    /// folder changes; the next pass places it then.
    fn ends_the_same(&mut self, f: &FileRow) -> bool {
        let same = self
            .store
            .file(&f.id)
            .is_ok_and(|now| now.answer == f.answer);
        self.report.left += usize::from(!same);
        same
    }

    /// The steps of 3.7, each from the blob folder, each safe to repeat: the copy with the bytes
    /// that were sent, then the original with the team's head, unless the person edited again.
    async fn place_conflict(
        &mut self,
        p: &ProjectRow,
        folder: &Path,
        f: &FileRow,
    ) -> Result<(), FilesError> {
        let Some(body) = f
            .answer
            .as_deref()
            .and_then(|a| serde_json::from_str::<ErrorBody>(a).ok())
        else {
            return Ok(());
        };
        let Some(Current::ProjectFile(now_file)) = body.current else {
            return Ok(());
        };
        let (Some(copy), Some(sent)) = (now_file.conflict_copy.clone(), f.write_sha256.clone())
        else {
            return Ok(());
        };
        // The server names the copy's path, and it becomes a file name here.
        pf::check_path(&copy.path)?;
        if f.write_size.is_some() {
            return self
                .place_big_conflict(p, folder, f, &copy, &now_file.file, &sent)
                .await;
        }
        // 1. The copy.
        {
            let _lock = lock_project(self.folders, &p.id)?;
            let at = disk_path(folder, &copy.path);
            if disk_sha(&at)?.as_deref() != Some(sent.as_str()) && at.symlink_metadata().is_err() {
                let bytes = self.blobs.get(&sent)?;
                write_whole(&at, &bytes, f.write_executable.unwrap_or(false))?;
            }
        }
        // 2. or 3. The original: the team's head, fetched before the lock is taken again.
        let head = &now_file.file;
        if in_bucket(head) {
            return self.place_over_big_head(p, folder, f, &copy, &sent);
        }
        let Some(head_bytes) = self.text_for_conflict(p, f, head).await? else {
            return Ok(());
        };
        let _lock = lock_project(self.folders, &p.id)?;
        if !self.ends_the_same(f) {
            return Ok(());
        }
        let at = disk_path(folder, &f.path);
        let on_disk = disk_sha(&at)?;
        let untouched = on_disk.as_deref() == Some(sent.as_str());
        // The head is already there: an earlier try replaced the file and stopped before the
        // row moved. That is step 2 done, not a new edit.
        let replaced = on_disk.is_some()
            && on_disk == head.sha256
            && f.disk_sha256.as_deref() == Some(sent.as_str());
        if untouched {
            let as_sent = |old: &Path| Ok(disk_sha(old)?.as_deref() == Some(sent.as_str()));
            let placed = match &head_bytes {
                Some(bytes) => write_over(&at, bytes, head.executable, as_sent)?,
                None => remove_if(folder, &at, as_sent)?,
            };
            if !placed {
                // The person saved it since the look: the next pass looks at both files again.
                self.report.left += 1;
                return Ok(());
            }
        }
        self.store
            .conflict_placed(&f.id, &copy, untouched || replaced)?;
        self.report.conflicts += 1;
        Ok(())
    }

    /// The original of a small file's conflict when the team's head is in the bucket: its
    /// bytes are never read here. The copy holds what was sent (written from the blob folder),
    /// so a file still as it was sent leaves the folder, and the team's newest follows the
    /// presence rules (fetched by itself or not here). A file edited again keeps its bytes and
    /// is sent again. Safe to repeat.
    fn place_over_big_head(
        &mut self,
        p: &ProjectRow,
        folder: &Path,
        f: &FileRow,
        copy: &ProjectFileView,
        sent: &str,
    ) -> Result<(), FilesError> {
        let _lock = lock_project(self.folders, &p.id)?;
        if !self.ends_the_same(f) {
            return Ok(());
        }
        let f = self.store.file(&f.id)?;
        let at = disk_path(folder, &f.path);
        let on_disk = disk_sha(&at)?;
        let untouched = on_disk.as_deref() == Some(sent);
        // An earlier try removed it and stopped before the row moved: that step is done.
        let removed = on_disk.is_none()
            && at.symlink_metadata().is_err()
            && f.on_disk
            && f.disk_sha256.as_deref() == Some(sent);
        if untouched
            && !remove_if(folder, &at, |old| {
                Ok(disk_sha(old)?.as_deref() == Some(sent))
            })?
        {
            // The person saved it since the look: the next pass looks at it again.
            self.report.left += 1;
            return Ok(());
        }
        let to = disk_path(folder, &copy.path);
        let copy_ns = match disk_sha(&to)? {
            Some(sha) if sha == sent => Some(scan::mtime_ns(&std::fs::symlink_metadata(&to)?)),
            _ => None,
        };
        let placed = store::BigPlaced {
            copy_moved_ns: copy_ns,
            original_away: true,
            sandbox: self.options.sandbox,
        };
        self.store
            .big_conflict_placed(&f.id, copy, untouched || removed, placed)?;
        self.report.conflicts += 1;
        Ok(())
    }

    // ---- 5. Fetch (5.6) ----

    async fn fetch(&mut self, p: &ProjectRow, folder: &Path) -> Result<(), FilesError> {
        let (Some(server), Some(team)) = (self.server, p.team_id.clone()) else {
            return Ok(());
        };
        let mut cursor = p.cursor;
        if self.seq.is_none_or(|seq| seq > cursor) {
            loop {
                if self.late() {
                    self.report.left += 1;
                    break;
                }
                let query = format!("after={cursor}&limit={}", pf::LIST_LIMIT);
                let reply: Reply<One<ProjectChanges>> = server
                    .route::<(), _>("project_changes", &[&team, &p.id], Some(&query), None)
                    .await;
                let page = match reply {
                    Reply::Done { answer, .. } => answer.view,
                    Reply::NotMember(_) => {
                        self.store
                            .project_home(&p.id, ProjectHomeMove::Leave, None)?;
                        return Ok(());
                    }
                    _ => return Ok(()),
                };
                if page.reset {
                    self.store.reset_cursor(&p.id)?;
                    if cursor == 0 {
                        break;
                    }
                    cursor = 0;
                    continue;
                }
                // The last change of the page before the first one that has to be seen again.
                let (mut whole, mut seen) = (true, cursor);
                for view in &page.files {
                    self.at = Some(view.path.clone());
                    match self.record_head(p, folder, view).await {
                        Ok(true) if whole => seen = view.seq,
                        Ok(true) => {}
                        Ok(false) => whole = false,
                        Err(e) => {
                            self.skip(&view.path, e)?;
                            whole = false;
                        }
                    }
                }
                if !whole {
                    self.store.set_cursor(&p.id, seen)?;
                    break;
                }
                self.store.set_cursor(&p.id, page.next_after)?;
                cursor = page.next_after;
                if !page.more {
                    break;
                }
            }
        }
        if self.options.read_only {
            self.hold_read_only_changes(p)?;
        }
        self.put_heads_in_place(p, folder).await?;
        // Big files asked for (Get), or small enough to come by themselves; in a sandbox,
        // which fetches none by itself, only the one asked for in the command.
        self.fetch_coming(p).await?;
        Ok(())
    }

    async fn fetch_coming(&mut self, p: &ProjectRow) -> Result<(), FilesError> {
        let todo: Vec<FileRow> = self
            .store
            .files(&p.id)?
            .into_iter()
            .filter(|f| f.presence == Some(Presence::Coming))
            .filter(|f| self.options.moves_big(&f.path))
            .collect();
        for f in todo {
            if self.late() {
                self.report.left += 1;
                continue;
            }
            self.at = Some(f.path.clone());
            if let Err(e) = self.fetch_one(p, &f).await {
                self.skip(&f.path, e)?;
            }
        }
        Ok(())
    }

    async fn fetch_big(
        &mut self,
        p: &ProjectRow,
        _folder: &Path,
        f: &FileRow,
    ) -> Result<(), FilesError> {
        self.fetch_one(p, f).await
    }

    async fn fetch_one(&mut self, p: &ProjectRow, f: &FileRow) -> Result<(), FilesError> {
        let (Some(server), Some(team)) = (self.server, p.team_id.clone()) else {
            return Ok(());
        };
        let moving = self.moving(&f.path);
        let fetched =
            super::presence::fetch_version(self.store, self.folders, server, &team, p, f, moving);
        match fetched.await? {
            super::presence::Fetched::Done => self.report.fetched += 1,
            super::presence::Fetched::Later => self.report.left += 1,
            super::presence::Fetched::Failed | super::presence::Fetched::Dropped => {}
        }
        Ok(())
    }

    /// A conflict of a big file (3.7 with no blob folder): the file is moved to the copy's
    /// path by a rename, if it is still what was sent; then the original is the team's newest,
    /// put in place when it is in the database, or not on disk (coming or not here) when it is
    /// in the bucket. A file edited again keeps its bytes, and its copy is only in the bucket.
    async fn place_big_conflict(
        &mut self,
        p: &ProjectRow,
        folder: &Path,
        f: &FileRow,
        copy: &ProjectFileView,
        head: &ProjectFileView,
        sent: &str,
    ) -> Result<(), FilesError> {
        let head_big = head
            .stored
            .as_ref()
            .and_then(|s| s.place.known())
            .is_some_and(|pl| pl == Place::Bucket);
        let head_bytes = if head_big {
            None
        } else {
            let Some(text) = self.text_for_conflict(p, f, head).await? else {
                return Ok(());
            };
            text
        };
        let _lock = lock_project(self.folders, &p.id)?;
        if !self.ends_the_same(f) {
            return Ok(());
        }
        let f = self.store.file(&f.id)?;
        let at = disk_path(folder, &f.path);
        let to = disk_path(folder, &copy.path);
        let untouched = f.disk_sha256.as_deref() == Some(sent)
            && super::bucket::still(
                &at,
                f.disk_size.unwrap_or_default(),
                f.disk_mtime_ns.unwrap_or_default(),
            );
        // The copy may be here already: fetched by itself while the conflict waited.
        let copy_here = self
            .store
            .file(copy.id.as_str())
            .ok()
            .filter(|c| c.on_disk && c.disk_sha256.as_deref() == Some(sent))
            .and_then(|c| {
                let (size, mtime) = (c.disk_size?, c.disk_mtime_ns?);
                super::bucket::still(&to, size, mtime).then_some(mtime)
            });
        let mut moved = None;
        if untouched && to.symlink_metadata().is_err() {
            platform::move_file(&at, &to)?;
            moved = Some(scan::mtime_ns(&std::fs::symlink_metadata(&to)?));
        } else if untouched && let Some(mtime) = copy_here {
            // The copy holds the bytes sent: the original's go.
            std::fs::remove_file(&at)?;
            moved = Some(mtime);
        } else if !untouched
            && at.symlink_metadata().is_err()
            && f.disk_sha256.as_deref() == Some(sent)
            && let Ok(m) = std::fs::symlink_metadata(&to)
            && m.is_file()
            && Some(m.len() as i64) == f.disk_size
        {
            // An earlier try moved it and stopped before the row moved: that step is done.
            moved = Some(scan::mtime_ns(&m));
        }
        if moved.is_some() {
            if let Some(bytes) = &head_bytes {
                write_whole(&at, bytes, head.executable)?;
            } else {
                remove_empty_parents(folder, &at);
            }
        }
        let placed = store::BigPlaced {
            copy_moved_ns: moved,
            original_away: head_big,
            sandbox: self.options.sandbox,
        };
        self.store
            .big_conflict_placed(&f.id, copy, moved.is_some(), placed)?;
        self.report.conflicts += 1;
        Ok(())
    }

    // ---- 6. Previews ----

    /// Makes and sends the previews of each picture whose newest version this machine has and
    /// whose previews are waiting: the server has none yet. A few per pass; never in a sandbox.
    async fn make_previews(&mut self, p: &ProjectRow, folder: &Path) -> Result<(), FilesError> {
        let (Some(server), Some(team)) = (self.server, p.team_id.clone()) else {
            return Ok(());
        };
        let todo: Vec<FileRow> = self
            .store
            .files(&p.id)?
            .into_iter()
            .filter(|f| {
                f.on_disk
                    && f.sync == FileSync::Synced
                    && f.head_version > 0
                    && f.base_version == f.head_version
                    && f.disk_sha256.is_some()
                    && f.disk_sha256 == f.head_sha256
                    && f.head_preview == Some(PreviewState::Waiting)
                    && f.head_kind.is_some_and(|k| {
                        !pm::previews_for(k, f.head_media_type.as_deref().unwrap_or("")).is_empty()
                    })
                    && f.head_sha256.as_deref().is_none_or(|sha| {
                        !super::previews::not_allowed_mark(self.folders, sha).exists()
                    })
            })
            .take(PREVIEWS_PER_PASS)
            .collect();
        for f in todo {
            if self.late() {
                self.report.left += 1;
                break;
            }
            self.at = Some(f.path.clone());
            let at = disk_path(folder, &f.path);
            let size = f.disk_size.unwrap_or_default();
            let sha = f.head_sha256.clone().unwrap_or_default();
            let answer = super::previews::send(
                server,
                self.folders,
                [&team, &p.id, &f.id],
                (f.head_version, &sha),
                &at,
                size,
            )
            .await;
            match answer {
                super::previews::PreviewsSent::Made(v)
                | super::previews::PreviewsSent::Failed(v) => {
                    let state = v
                        .stored
                        .as_ref()
                        .and_then(|s| s.preview.as_ref())
                        .and_then(|s| s.known())
                        .unwrap_or(PreviewState::Failed);
                    let facts = v.stored.as_ref().and_then(|s| s.facts.as_ref());
                    self.store
                        .set_head_preview(&f.id, v.version, state, facts)?;
                }
                super::previews::PreviewsSent::Later => self.report.left += 1,
                // This machine may not write the file: no more tries for these bytes.
                super::previews::PreviewsSent::NotAllowed => {
                    let mark = super::previews::not_allowed_mark(self.folders, &sha);
                    if let Some(dir) = mark.parent() {
                        let _ = std::fs::create_dir_all(dir);
                    }
                    let _ = platform::replace_file(&mark, b"");
                }
            }
        }
        self.fetch_previews(p, server, &team).await;
        Ok(())
    }

    /// Fetches the large preview of each picture not on this machine whose previews are ready,
    /// a few per pass, into the cache, while the cache is under three quarters full: the app
    /// and the look tool show it from there.
    async fn fetch_previews(&mut self, p: &ProjectRow, server: &Server, team: &str) {
        let dir = super::previews::cache_dir(self.folders);
        if super::previews::cache_bytes(&dir) >= super::previews::CACHE_MAX_BYTES / 4 * 3 {
            return;
        }
        let Ok(files) = self.store.files(&p.id) else {
            return;
        };
        let todo: Vec<FileRow> = files
            .into_iter()
            .filter(|f| {
                !f.on_disk
                    && matches!(f.presence, Some(Presence::NotHere | Presence::Coming))
                    && super::stored::preview_ready(f)
                    && f.head_sha256.as_deref().is_some_and(|sha| {
                        !super::previews::cache_path(self.folders, sha, PreviewSize::Large)
                            .is_file()
                    })
            })
            .take(PREVIEW_FETCHES_PER_PASS)
            .collect();
        for f in todo {
            if self.late() {
                break;
            }
            let sha = f.head_sha256.clone().unwrap_or_default();
            let _ = super::previews::fetch(
                self.folders,
                server,
                [team, &p.id, &f.id],
                f.head_version,
                &sha,
                PreviewSize::Large,
            )
            .await;
        }
    }

    /// In a read-only pass, a change the agent made since the last send is held back as
    /// `read_only` before the fetch, so the team's version is put back over it (plan 07, 6.3).
    fn hold_read_only_changes(&mut self, p: &ProjectRow) -> Result<(), FilesError> {
        let _lock = lock_project(self.folders, &p.id)?;
        for f in self.store.files(&p.id)? {
            if f.sync == FileSync::Pending && f.write_id.is_none() && f.head_version > 0 {
                self.at = Some(f.path.clone());
                self.store.hold(&f.id, HeldBack::ReadOnly)?;
            }
        }
        Ok(())
    }

    /// Records one change of the team's. Returns whether it is recorded: one that isn't is seen again
    /// by the next pass.
    async fn record_head(
        &mut self,
        p: &ProjectRow,
        folder: &Path,
        view: &ProjectFileView,
    ) -> Result<bool, FilesError> {
        let sandbox = self.options.sandbox;
        let local = {
            let _lock = lock_project(self.folders, &p.id)?;
            match self.store.record_head(&p.id, view, sandbox)? {
                HeadSeen::MaybeThis(local) | HeadSeen::Earlier(local) => local,
                seen => return self.make_room(p, folder, view, seen),
            }
        };
        let its = match local.write_id {
            // The answer to its write says more.
            Some(_) => None,
            None => self.file_of_the_team(p, &local.id).await,
        };
        let Some(its) = its else {
            self.report.left += 1;
            return Ok(false);
        };
        {
            let _lock = lock_project(self.folders, &p.id)?;
            let seen = match &its {
                Some(its) => self.store.record_head(&p.id, &its.file, sandbox)?,
                None => self.store.record_head_of(&p.id, view, sandbox, &local.id)?,
            };
            if seen != HeadSeen::Earlier(local.clone()) {
                return self.make_room(p, folder, view, seen);
            }
        }
        // `view` is of this file when the team has none of its id.
        let its = its.unwrap_or_else(|| ProjectFileVersions {
            file: view.clone(),
            versions: Vec::new(),
        });
        self.count_again(p, folder, &local, &its).await
    }

    /// The team is at an earlier version of `f` than its row, and `its` are the versions it has: the
    /// row counts as the team does from now on. Returns whether the change is recorded.
    ///
    /// The row moves first and the folder after it. A text that is missing while its row still has
    /// the number of the other file reads as one that a person deleted, and the team's file can have
    /// that number by now. One that is still there reads as an edit, and the server keeps both.
    async fn count_again(
        &mut self,
        p: &ProjectRow,
        folder: &Path,
        f: &FileRow,
        its: &ProjectFileVersions,
    ) -> Result<bool, FilesError> {
        let _lock = lock_project(self.folders, &p.id)?;
        if self.store.file(&f.id)? != *f {
            self.report.left += 1;
            return Ok(false);
        }
        self.store
            .count_again(f, its, self.options.sandbox, now())?;
        let gives_way = f.on_disk && !self.store.file(&f.id)?.on_disk;
        let at = disk_path(folder, &f.path);
        if gives_way && self.disk_is_as_scanned(f, &at)? {
            self.taken_out(folder, &at, f);
        }
        Ok(true)
    }

    /// The versions of the team's file with this id, or `Some(None)` when it has none. `None`: not
    /// known now.
    async fn file_of_the_team(
        &mut self,
        p: &ProjectRow,
        id: &str,
    ) -> Option<Option<ProjectFileVersions>> {
        let (Some(server), Some(team)) = (self.server, p.team_id.clone()) else {
            return None;
        };
        if self.late() {
            return None;
        }
        let reply: Reply<One<ProjectFileVersions>> = server
            .route::<(), _>("project_file_versions", &[&team, &p.id, id], None, None)
            .await;
        match reply {
            Reply::Done { answer, .. } => Some(Some(answer.view)),
            Reply::Refused { body, .. } if body.error.code.known() == Some(Code::NotFound) => {
                Some(None)
            }
            _ => None,
        }
    }

    /// After [`Store::record_head`] of `view`, under the project's lock: a file of this machine,
    /// never sent, at its path is moved aside first if it is held back (a rename loses no bytes) and
    /// the team's is a live one.
    /// Returns whether the change is recorded: one whose path the team's deleted file still has
    /// here is not, and is seen again after this pass removed that file.
    fn make_room(
        &mut self,
        p: &ProjectRow,
        folder: &Path,
        view: &ProjectFileView,
        seen: HeadSeen,
    ) -> Result<bool, FilesError> {
        match seen {
            HeadSeen::PathTaken(local) => {
                if local.sync != FileSync::HeldBack || local.base_version != 0 {
                    // Pending: its send gets `stale` and a conflict copy.
                    return Ok(true);
                }
                if view.status.known() != Some(FileStatus::Live) {
                    // A deleted file never comes into the folder: the one here is in no way.
                    return Ok(true);
                }
                let is_there = disk_path(folder, &local.path).symlink_metadata().is_ok();
                let aside = if is_there {
                    move_aside(self.store, &p.id, folder, &local.path)?
                } else {
                    name_aside(folder, &local.path)
                };
                self.store.move_aside(&local.id, &aside)?;
                Ok(!matches!(
                    self.store.record_head(&p.id, view, self.options.sandbox)?,
                    HeadSeen::PathTaken(_)
                ))
            }
            HeadSeen::PathLeaves(_) | HeadSeen::MaybeThis(_) | HeadSeen::Earlier(_) => {
                self.report.left += 1;
                Ok(false)
            }
            _ => Ok(true),
        }
    }

    /// Every clean file whose team version is newer than the disk's: fetched and put in place,
    /// or removed. In a read-only pass, also every file held back as `read_only`, even when the
    /// team has nothing newer: its version goes back over the agent's change (plan 07, 6.3).
    /// Each is checked against the disk again, under the lock, just before.
    async fn put_heads_in_place(
        &mut self,
        p: &ProjectRow,
        folder: &Path,
    ) -> Result<(), FilesError> {
        let todo: Vec<FileRow> = self
            .store
            .files(&p.id)?
            .into_iter()
            .filter(|f| {
                // A big change left unread in a read-only pass is never sent either.
                let held_read_only = f.sync == FileSync::HeldBack
                    && (f.held == Some(HeldBack::ReadOnly)
                        || (self.options.read_only && f.held == Some(HeldBack::AskToSend)));
                (f.head_version > f.base_version && (f.sync == FileSync::Synced || held_read_only))
                    || (self.options.read_only && held_read_only && f.head_version > 0)
            })
            // A version in the bucket whose fetch failed for good waits for a Get or a newer one.
            .filter(|f| {
                f.head_place != Some(Place::Bucket)
                    || fetches_again_by_itself(f.fetch_failed_version, f.head_version)
            })
            // A row recorded before the store refused such paths: never written.
            .filter(|f| pf::check_path(&f.path).is_ok())
            .collect();
        for f in todo {
            if self.late() {
                self.report.left += 1;
                continue;
            }
            self.at = Some(f.path.clone());
            if let Err(e) = self.put_head_in_place(p, folder, &f).await {
                self.skip(&f.path, e)?;
            }
        }
        Ok(())
    }

    async fn put_head_in_place(
        &mut self,
        p: &ProjectRow,
        folder: &Path,
        f: &FileRow,
    ) -> Result<(), FilesError> {
        if f.head_deleted {
            return self.remove_pulled(p, folder, f);
        }
        if f.head_place == Some(Place::Bucket) {
            // A big file here gets the team's newest from the bucket; in a sandbox, only when
            // asked for.
            if self.options.moves_big(&f.path) {
                self.fetch_big(p, folder, f).await?;
            }
            return Ok(());
        }
        let bytes = match self.content_of(p, f).await {
            Ok(Some(b)) => b,
            Err(e) if is_not_found(&e) && self.has_no_file(p, &f.id).await => {
                return self.team_has_none(p, f);
            }
            // No answer, or bytes that don't match: tried again next pass.
            Ok(None) | Err(_) => {
                self.report.left += 1;
                return Ok(());
            }
        };
        self.replace_pulled(p, folder, f, &bytes)
    }

    fn replace_pulled(
        &mut self,
        p: &ProjectRow,
        folder: &Path,
        f: &FileRow,
        pulled: &Pulled,
    ) -> Result<(), FilesError> {
        let (bytes, version, executable) = (&pulled.bytes, pulled.version, pulled.executable);
        let _lock = lock_project(self.folders, &p.id)?;
        let f = self.store.file(&f.id)?;
        let at = disk_path(folder, &f.path);
        if !self.disk_is_as_scanned(&f, &at)? {
            // The person changed it since the scan: the next scan records it, and it is sent.
            return Ok(());
        }
        let aside = move_unsent_big_aside(self.store, folder, &f)?;
        let sha = self.blobs.put(bytes)?;
        let still = |old: &Path| {
            if aside {
                return Ok(old.symlink_metadata().is_err());
            }
            as_scanned(&f, old)
        };
        match write_over(&at, bytes, executable, still) {
            Ok(true) => {}
            // The person changed it meanwhile: as above.
            Ok(false) => return Ok(()),
            // A file open in another program on Windows can't be replaced: tried again next pass.
            Err(_) => {
                self.report.left += 1;
                return Ok(());
            }
        }
        let Some(stat) = stat_of_written(&at, &sha, executable)? else {
            // The person changed it right after: as above, and the server keeps both.
            return Ok(());
        };
        self.store.pulled(
            &f.id,
            version,
            Some(&sha),
            Some(&stat),
            pulled.session.as_deref(),
            now(),
        )?;
        self.report.fetched += 1;
        Ok(())
    }

    fn remove_pulled(
        &mut self,
        p: &ProjectRow,
        folder: &Path,
        f: &FileRow,
    ) -> Result<(), FilesError> {
        let _lock = lock_project(self.folders, &p.id)?;
        let f = self.store.file(&f.id)?;
        let at = disk_path(folder, &f.path);
        if !self.disk_is_as_scanned(&f, &at)? {
            return Ok(());
        }
        let aside = move_unsent_big_aside(self.store, folder, &f)?;
        if f.on_disk && !aside && !self.taken_out(folder, &at, &f) {
            return Ok(());
        }
        self.store
            .pulled(&f.id, f.head_version, None, None, None, now())?;
        self.report.fetched += 1;
        Ok(())
    }

    /// Removes the file of `f` at `at` from the folder. `false`: it stays, because a person changed it
    /// meanwhile (the next scan records that) or because it is in use (the next pass tries again).
    fn taken_out(&mut self, folder: &Path, at: &Path, f: &FileRow) -> bool {
        remove_if(folder, at, |old| as_scanned(f, old)).unwrap_or_else(|_| {
            self.report.left += 1;
            false
        })
    }

    /// Whether the disk still holds what the row says (nothing there when the row says gone).
    /// A file held back here is about to be replaced: its bytes go to the blob folder first, so
    /// the agent's change stays in this machine's history.
    fn disk_is_as_scanned(&mut self, f: &FileRow, at: &Path) -> Result<bool, FilesError> {
        if !as_scanned(f, at)? {
            return Ok(false);
        }
        if f.sync == FileSync::HeldBack && f.on_disk && !is_big(f) {
            self.blobs.put(&std::fs::read(at)?)?;
        }
        Ok(true)
    }

    /// The bytes of a file's newest team version, checked against their SHA-256: from the blob
    /// folder when this machine has them, else from the server.
    async fn content_of(
        &mut self,
        p: &ProjectRow,
        f: &FileRow,
    ) -> Result<Option<Pulled>, FilesError> {
        if let Some(sha) = &f.head_sha256 {
            let kept = self
                .store
                .versions(&f.id)?
                .into_iter()
                .find(|v| v.server_version == Some(f.head_version));
            if let Some(v) = kept
                && v.sha256.as_deref() == Some(sha.as_str())
                && let Ok(bytes) = self.blobs.get(sha)
            {
                return Ok(Some(Pulled {
                    bytes,
                    version: f.head_version,
                    executable: v.executable,
                    session: v.session_id,
                }));
            }
        }
        let (Some(server), Some(team)) = (self.server, p.team_id.clone()) else {
            return Ok(None);
        };
        let query = format!("version={}", f.head_version);
        let reply: Reply<One<ProjectFileContent>> = server
            .route::<(), _>("project_file", &[&team, &p.id, &f.id], Some(&query), None)
            .await;
        let c = match reply {
            Reply::Done { answer, .. } => answer.view,
            Reply::Refused { body, .. } => return Err(FilesError::Refused(refusal_of(&body))),
            _ => return Ok(None),
        };
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(&c.content) else {
            return Ok(None);
        };
        if c.version.sha256.as_deref() != Some(sha256_hex(&bytes).as_str()) {
            return Ok(None);
        }
        Ok(Some(Pulled {
            bytes,
            version: c.version.version,
            executable: c.version.executable,
            session: c.version.by.session.map(|s| s.as_str().to_owned()),
        }))
    }

    /// Whether the team says that it has no file with this id. Asked after its content wasn't found:
    /// that can also be so for a version that the team lost.
    async fn has_no_file(&mut self, p: &ProjectRow, id: &str) -> bool {
        matches!(self.file_of_the_team(p, id).await, Some(None))
    }

    /// Nothing more comes for `f` ([`Store::team_has_none`]).
    fn team_has_none(&mut self, p: &ProjectRow, f: &FileRow) -> Result<(), FilesError> {
        let _lock = lock_project(self.folders, &p.id)?;
        match self.store.team_has_none(f) {
            // It changed meanwhile: the next pass asks again if it has to.
            Err(store::StoreError::Refused(r)) if r.code == Code::Stale => {
                self.report.left += 1;
                Ok(())
            }
            done => Ok(done?),
        }
    }

    /// The text of the team's file `head`, which the conflict `f` ends with; `Some(None)`: it is
    /// deleted. `None`: the team has it no more, and the next pass ends the conflict with that.
    async fn text_for_conflict(
        &mut self,
        p: &ProjectRow,
        f: &FileRow,
        head: &ProjectFileView,
    ) -> Result<Option<Option<Vec<u8>>>, FilesError> {
        let Some(sha) = &head.sha256 else {
            return Ok(Some(None));
        };
        if self.blobs.has(sha) {
            return Ok(Some(Some(self.blobs.get(sha)?)));
        }
        match self.content(p, head).await {
            Err(e) if is_not_found(&e) && self.has_no_file(p, head.id.as_str()).await => {
                self.team_has_none(p, f)?;
                self.report.left += 1;
                Ok(None)
            }
            text => Ok(Some(Some(text?))),
        }
    }

    /// The content of a team file's newest version, for a conflict's original.
    async fn content(
        &mut self,
        p: &ProjectRow,
        head: &ProjectFileView,
    ) -> Result<Vec<u8>, FilesError> {
        let (Some(server), Some(team)) = (self.server, p.team_id.clone()) else {
            return Err(FilesError::Refused(Refusal::new(Code::NoAnswer)));
        };
        let query = format!("version={}", head.version);
        let reply: Reply<One<ProjectFileContent>> = server
            .route::<(), _>(
                "project_file",
                &[&team, &p.id, head.id.as_str()],
                Some(&query),
                None,
            )
            .await;
        let answer = match reply {
            Reply::Done { answer, .. } => answer,
            Reply::Refused { body, .. } | Reply::NotMember(body) => {
                return Err(FilesError::Refused(refusal_of(&body)));
            }
            Reply::NoAnswer(why) => {
                return Err(FilesError::Refused(Refusal::with_message(
                    Code::NoAnswer,
                    why,
                )));
            }
            _ => return Err(FilesError::Refused(Refusal::new(Code::NoAnswer))),
        };
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(&answer.view.content)
            .map_err(|_| FilesError::Refused(Refusal::new(Code::NoAnswer)))?;
        if head.sha256.as_deref() != Some(sha256_hex(&bytes).as_str()) {
            return Err(FilesError::Refused(Refusal::new(Code::NoAnswer)));
        }
        self.blobs.put(&bytes)?;
        Ok(bytes)
    }
}

/// Whether the team answered that what was asked for isn't there.
fn is_not_found(e: &FilesError) -> bool {
    matches!(e, FilesError::Refused(r) if r.code == Code::NotFound)
}

/// Whether the file on disk is over what is kept in the blob folder and read whole.
fn is_big(f: &FileRow) -> bool {
    f.on_disk && f.disk_size.is_some_and(|z| z > pf::MAX_FILE_BYTES as i64)
}

/// Whether the file at `at` is what the row says of the disk, with nothing there when the row says
/// that it is gone. A big file is never read whole: its size and time say it is what was scanned.
pub(super) fn as_scanned(f: &FileRow, at: &Path) -> std::io::Result<bool> {
    if is_big(f) {
        return Ok(super::bucket::still(
            at,
            f.disk_size.unwrap_or_default(),
            f.disk_mtime_ns.unwrap_or_default(),
        ));
    }
    let on_disk = disk_sha(at)?;
    Ok(on_disk == f.disk_sha256 || (on_disk.is_none() && !f.on_disk))
}

/// A big file here whose bytes the team doesn't have (held back, or changes not sent) is never
/// overwritten or removed: its bytes are too big for the blob folder, so it moves aside first,
/// by a rename that never replaces another file. The next scan records the copy as this
/// machine's. Returns whether it moved.
fn move_unsent_big_aside(
    store: &mut Store,
    folder: &Path,
    f: &FileRow,
) -> Result<bool, FilesError> {
    if !is_big(f) || !(f.unsent() || f.sync == FileSync::HeldBack) {
        return Ok(false);
    }
    move_aside(store, &f.project_id, folder, &f.path)?;
    Ok(true)
}

fn folder_refusal() -> Refusal {
    Refusal::with_message(
        Code::WrongState,
        "The project folder needs a person's decision first: rondun files status.",
    )
}

/// Whether the file at `at` is one that a write, a fetch or a put left behind. A part file that no
/// transfer goes on with (`in_use`) and that is untouched for an hour is what a fetch whose file went
/// away or moved to the database, or a put cut by a stop, left. Up to 5 GiB each.
fn is_stray_file(at: &Path, in_use: &HashSet<PathBuf>) -> bool {
    let (Some(name), Ok(meta)) = (at.file_name(), at.symlink_metadata()) else {
        return false;
    };
    let name = name.to_string_lossy();
    let part = || {
        super::presence::is_part(&name) && !in_use.contains(at) && age_of(&meta) >= STRAY_PART_AGE
    };
    meta.is_file() && (is_stray_temp(&name, &meta) || part())
}

/// Every such file in `dir` and in the folders in it.
fn stray_files(dir: &Path, depth: usize, in_use: &HashSet<PathBuf>, found: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let is_dir = e.path().symlink_metadata().is_ok_and(|m| m.is_dir());
        if is_dir {
            let name = e.file_name();
            if depth < 64 && !pf::ignored(&format!("{}/", name.to_string_lossy())) {
                stray_files(&e.path(), depth + 1, in_use, found);
            }
        } else if is_stray_file(&e.path(), in_use) {
            found.push(e.path());
        }
    }
}

/// Writes a file whole, making its folders, with the run bit the team's version has.
pub(crate) fn write_whole(at: &Path, bytes: &[u8], executable: bool) -> std::io::Result<()> {
    if let Some(parent) = at.parent() {
        std::fs::create_dir_all(parent)?;
    }
    platform::replace_file(at, bytes)?;
    platform::set_executable(at, executable)
}

/// [`write_whole`] over a file that a person may save at any time, without a lock: only while
/// `still` says of the one there that it may be written over ([`platform::replace_file_if`]).
/// `false`: they saved it since, and it stays.
pub(super) fn write_over(
    at: &Path,
    bytes: &[u8],
    executable: bool,
    still: impl FnMut(&Path) -> std::io::Result<bool>,
) -> std::io::Result<bool> {
    if let Some(parent) = at.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let written = platform::replace_file_if(at, bytes, still)?;
    if written {
        platform::set_executable(at, executable)?;
    }
    Ok(written)
}

/// Removes such a file, and the folders above it that are empty then
/// ([`platform::remove_file_if`]). `false`: they saved it since, and it stays.
pub(super) fn remove_if(
    folder: &Path,
    at: &Path,
    still: impl FnMut(&Path) -> std::io::Result<bool>,
) -> std::io::Result<bool> {
    let removed = platform::remove_file_if(at, still)?;
    if removed {
        remove_empty_parents(folder, at);
    }
    Ok(removed)
}

/// Removes the folders above `file` that are empty now, up to the project folder.
pub(crate) fn remove_empty_parents(folder: &Path, file: &Path) {
    let mut dir = file.parent();
    while let Some(d) = dir {
        if d == folder || !d.starts_with(folder) || std::fs::remove_dir(d).is_err() {
            break;
        }
        dir = d.parent();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::mirror::tests::{back_in_team, scan_one, setup};

    /// A file that waits for a person's yes makes room for the team's of the same name, a moment
    /// after somebody wrote to it. What was written waits where it is now, with no scan between.
    #[test]
    fn what_waits_is_moved_aside_with_what_no_scan_saw() {
        let (root, folders, mut store, _, repository) = setup("aside");
        let p = store
            .ensure_project(&repository, &|_: &str| false, &store::new_id(), now())
            .unwrap();
        let folder = folder_of(&folders, &p);
        std::fs::create_dir_all(&folder).unwrap();
        let big = "b".repeat(pf::MAX_FILE_BYTES + 1);
        for path in ["small.md", "big.md"] {
            std::fs::write(folder.join(path), "waits").unwrap();
            scan_one(&mut store, &folders, &p, path);
        }
        back_in_team(&mut store, &p);
        for (path, text) in [("small.md", "edited"), ("big.md", &big), ("new.md", "new")] {
            std::fs::write(folder.join(path), text).unwrap();
            let aside = move_aside(&mut store, &p.id, &folder, path).unwrap();
            assert!(!folder.join(path).exists());
            let held = scan_one(&mut store, &folders, &p, &aside);
            let want = (path != "new.md").then_some(HeldBack::NotShared);
            assert_eq!(held, want, "{path}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
