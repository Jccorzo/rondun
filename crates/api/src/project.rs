//! Project files (plan 07, section 4): the views, requests and answers of the team server's
//! routes, of the local core's socket routes, and of the four MCP tools, in one file.
//!
//! A file's content travels as base64 text (standard alphabet, with padding) in a JSON field; a
//! file sent this way is at most 1 MiB; a bigger one goes to the bucket
//! ([`crate::project_media`]). Answers carry words as [`OpenWord`]; requests as [`Word`]. Every state
//! and word comes from `rules::project` and `rules::project_file`.

use crate::common::*;
use crate::error::{ErrorBody, ErrorDetail};
use crate::project_media::{
    BucketUse, EntryStored, LocalStoredView, NotText, StoredView, TeamFilesUse,
};
use crate::views::{ActionView, RepositoryRef};
use crate::word::{OpenWord, Word};
use rules::actions::Surface;
use rules::project::{
    FolderChoice, FolderState, Follow, ProjectLink, ProjectState, Sending, ShortcutStatus,
};
use rules::project_file::{
    CopyAnswer, CopyVerdict, FileStatus, FileWord, HeldBack, ResolveAction, VersionKind,
    VersionSource, VersionStatus, Visibility,
};
use rules::repository::Home;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

// ---- Views ----

/// A project, as answers name it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectRef {
    pub id: ProjectId,
    pub name: String,
}

/// A project of a team.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectView {
    pub id: ProjectId,
    pub team: TeamId,
    pub name: String,
    pub state: OpenWord<ProjectState>,
    pub repositories: Vec<RepositoryRef>,
    /// The project's newest change number.
    pub seq: i64,
    pub live_files: i64,
    pub stored_bytes: i64,
    pub max_files: i64,
    pub max_bytes: i64,
    /// Open conflict copies in the project that this reader may see.
    #[serde(default)]
    pub open_conflicts: i64,
    pub created_at: Time,
    pub actions: Vec<ActionView>,
    /// Its bytes in the bucket and the team's. `None` from an older server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bucket: Option<BucketUse>,
}

/// Who made a version.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FileAuthor {
    /// `None` when the account is gone ("someone who left").
    pub user: Option<PersonRef>,
    /// The machine's name; `None` for a browser or a cloud key.
    pub machine: Option<String>,
    pub cloud: bool,
    pub surface: OpenWord<Surface>,
    pub session: Option<SessionId>,
}

/// The file a conflict copy was meant for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ConflictOf {
    pub file: ProjectFileId,
    pub path: String,
    /// The version its writer had seen.
    pub base_version: i64,
}

/// One file of a project, at its newest version.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectFileView {
    pub id: ProjectFileId,
    pub project: ProjectId,
    pub path: String,
    pub visibility: OpenWord<Visibility>,
    pub status: OpenWord<FileStatus>,
    /// The newest version.
    pub version: i64,
    pub kind: OpenWord<VersionKind>,
    /// The project's change number of that version.
    pub seq: i64,
    /// `None` when the newest version is a delete.
    pub size: Option<i64>,
    /// Lower-case hex.
    pub sha256: Option<String>,
    pub executable: bool,
    pub changed_at: Time,
    pub changed_by: FileAuthor,
    /// Set while this file is an unresolved conflict copy.
    pub conflict_of: Option<ConflictOf>,
    /// How many unresolved conflict copies this file has.
    pub open_conflicts: i64,
    /// When a deleted file stops being restorable.
    pub restorable_until: Option<Time>,
    pub actions: Vec<ActionView>,
    /// Where the newest version's bytes are and what they are. `None` for a delete, and from an
    /// older server: then the bytes are in the database.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stored: Option<StoredView>,
}

/// One version of a file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectFileVersionView {
    pub write: FileWriteId,
    pub version: i64,
    pub kind: OpenWord<VersionKind>,
    pub status: OpenWord<VersionStatus>,
    pub base_version: i64,
    pub size: Option<i64>,
    pub sha256: Option<String>,
    pub executable: bool,
    pub at: Time,
    pub by: FileAuthor,
    pub actions: Vec<ActionView>,
    /// Where this version's bytes are and what they are. `None` for a delete, and from an older
    /// server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stored: Option<StoredView>,
}

/// A read-only view, for one repository's agents, of a folder or file of another project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ShortcutView {
    pub id: ShortcutId,
    pub repository: RepositoryId,
    pub source: ProjectRef,
    /// `''`: the whole project; `design/`: a folder; `plans/rollout.md`: one file.
    pub prefix: String,
    pub status: OpenWord<ShortcutStatus>,
    pub created_by: Option<PersonRef>,
    pub created_at: Time,
    pub actions: Vec<ActionView>,
}

// ---- Requests ----

/// `PUT …/projects/{project}`: make a project with the id the caller made.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectPut {
    pub name: String,
}

/// `POST …/projects/{project}/delete`. `name` must equal the project's name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectDelete {
    pub name: String,
}

/// `PUT …/repositories/{repository}/project`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RepositoryProjectSet {
    pub project: ProjectId,
    /// The name, when `project` doesn't exist yet.
    pub name: Option<String>,
    /// The project the caller saw the repository in. Set only to move it.
    pub seen: Option<ProjectId>,
}

/// `PUT …/repositories/{repository}/shortcuts/{shortcut}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ShortcutPut {
    pub source: ProjectId,
    pub prefix: String,
}

/// `PUT …/files/{file}/writes/{write}`: one save. A retry sends the same write id and bytes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectFileWrite {
    pub path: String,
    /// The version the caller saw. 0: none.
    pub base_version: i64,
    /// Base64.
    pub content: String,
    /// SHA-256 of the bytes, lower-case hex. The server checks it: `bad_input` if it differs.
    pub sha256: String,
    pub executable: bool,
    pub session: Option<SessionId>,
}

/// `POST …/files/{file}/delete`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectFileDelete {
    pub write: FileWriteId,
    pub seen_version: i64,
}

/// One file of a `POST …/projects/{project}/delete-files`: what `project_file_delete` takes,
/// with the file's id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectFileDeleteOne {
    pub file: ProjectFileId,
    pub write: FileWriteId,
    pub seen_version: i64,
}

/// `POST …/projects/{project}/delete-files`: delete several files at once
/// (`rules::project_file::DELETE_MANY_MAX` at most). Each is deleted, or refused, on its own;
/// a retry sends the same write ids and gets the same answers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectFilesDelete {
    pub files: Vec<ProjectFileDeleteOne>,
}

/// `POST …/files/{file}/purge`: delete a deleted file permanently. Its content is cleared now,
/// not after its 30 days, and it can't be restored any more.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectFilePurge {
    /// The version the caller saw: the file's delete.
    pub seen_version: i64,
}

/// `POST …/files/{file}/purge-versions`: clear the content of every version but the newest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectFilePurgeVersions {
    /// The newest version the caller saw: the one that is kept.
    pub seen_version: i64,
}

/// `POST …/projects/{project}/empty-deleted`: delete permanently every deleted file the caller
/// may delete, that was deleted at or before the change they saw.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectEmptyDeleted {
    /// The project's change number the caller saw (`ProjectView::seq`). A file deleted after it
    /// is left alone.
    pub seen_seq: i64,
}

/// `POST …/files/{file}/restore`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectFileRestore {
    pub write: FileWriteId,
    pub seen_version: i64,
    /// The version whose content comes back. `None`: undo the delete.
    pub version: Option<i64>,
}

/// `POST …/files/{file}/resolve`, on a conflict copy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectFileResolve {
    pub write: FileWriteId,
    pub action: Word<ResolveAction>,
    /// For `use_copy`: the original's version the person saw.
    pub seen_original: Option<i64>,
}

/// `POST …/files/{file}/share`: a personal file becomes a new team file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectFileShare {
    pub write: FileWriteId,
    /// The id of the new team file.
    pub new_file: ProjectFileId,
    pub seen_version: i64,
    /// Where it goes. `None`: the same path without `personal/`.
    pub path: Option<String>,
}

// ---- Answers (each `…Answer` is `One<…>`) ----

/// `GET /v0/teams/{team}/projects`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Projects {
    pub projects: Vec<ProjectView>,
    /// The team's room for project files. `None` from an older server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team: Option<TeamFilesUse>,
}

/// A repository's project and its shortcuts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RepositoryProject {
    pub project: ProjectView,
    pub shortcuts: Vec<ShortcutView>,
    /// False when the repository already had a project and it was returned instead.
    pub attached_now: bool,
}

/// `GET /v0/cloud-key`: what this cloud key reaches.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CloudKeyScope {
    pub team: TeamId,
    pub repository: RepositoryId,
    pub repository_name: String,
    pub person: PersonRef,
    pub project: Option<ProjectRef>,
    pub shortcuts: Vec<ShortcutView>,
}

/// `GET …/projects/{project}/changes?after=&limit=`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectChanges {
    pub project: ProjectRef,
    /// Files changed after the cursor that the caller may see, oldest change first.
    pub files: Vec<ProjectFileView>,
    /// Send this as `after` next time.
    pub next_after: i64,
    pub more: bool,
    /// True when `after` was beyond the project's newest change: start again from 0.
    pub reset: bool,
}

/// `GET …/projects/{project}/files`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectFiles {
    pub project: ProjectView,
    pub files: Vec<ProjectFileView>,
    pub more: bool,
}

/// `GET …/files/{file}?version=`: the content of one version. A version kept in the bucket
/// (over 1 MiB, `StoredView::place`) has no content here: `wrong_state`; its bytes are read
/// through `project_file_link`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectFileContent {
    pub file: ProjectFileView,
    pub version: ProjectFileVersionView,
    /// Base64.
    pub content: String,
}

/// `GET …/files/{file}/versions`, newest first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectFileVersions {
    pub file: ProjectFileView,
    pub versions: Vec<ProjectFileVersionView>,
}

/// The answer to a write that was stored, or had nothing to store.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectFileWritten {
    pub file: ProjectFileView,
    pub created: bool,
    /// True when the file was deleted and this write brought it back.
    pub restored: bool,
    /// True when the file already had this content and nothing was stored.
    pub unchanged: bool,
}

/// The answer for one file of a `delete-files`: the file as `project_file_delete` would answer
/// it, or that route's refusal. Exactly one of `file` and `error` is set.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectFileDeleteResult {
    pub id: ProjectFileId,
    pub file: Option<ProjectFileView>,
    pub error: Option<crate::error::ErrorBody>,
}

/// `POST …/projects/{project}/delete-files`: one result per file, in the order asked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectFilesDeleted {
    pub results: Vec<ProjectFileDeleteResult>,
}

/// The answer to `purge` and `purge-versions`: the file now, and the bytes taken off the
/// project's stored bytes (0 when there was nothing left to clear).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectFilePurged {
    pub file: ProjectFileView,
    pub freed_bytes: i64,
}

/// `POST …/projects/{project}/empty-deleted`: the project now, how many files were deleted
/// permanently, and the bytes freed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectEmptied {
    pub project: ProjectView,
    pub files: i64,
    pub freed_bytes: i64,
}

/// The `current` of a write refused as `stale`: the file now, and the copy that keeps the
/// caller's content. `conflict_copy` is `None` for a delete or restore refused as `stale`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectFileNow {
    pub file: ProjectFileView,
    pub conflict_copy: Option<ProjectFileView>,
}

// ---- The local core's socket (4.6) ----

/// How many files of a project on this machine stand where.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FileCounts {
    pub files: i64,
    pub pending: i64,
    pub held_back: i64,
    pub conflicts: i64,
    pub refused: i64,
    pub incoming: i64,
    /// Files in the bucket whose bytes are not on this machine.
    #[serde(default)]
    pub not_here: i64,
}

/// For a folder at `many_missing`: how many files are gone, and up to 20 of their paths.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MissingFiles {
    pub count: i64,
    pub paths: Vec<String>,
}

/// Repository-level detail for a repository linked to a project (git remote, checkouts, cloud).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectRepositoryDetail {
    /// This machine's id for the repository: what the core's routes take.
    pub id: RepositoryId,
    /// The id the team knows the repository by, once it is in a team. It can differ from
    /// `id`. A link to the web uses this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_repository: Option<RepositoryId>,
    pub name: String,
    pub home: OpenWord<Home>,
    /// Whether this project is known to be the repository's, or its team's is still looked up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<OpenWord<ProjectLink>>,
    pub is_git: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checkouts: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cloud_agents: Vec<String>,
    /// Why the team refused this repository's last join, while it is on this machine only
    /// again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<ErrorDetail>,
}

/// A project as this machine keeps it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LocalProjectView {
    pub project: ProjectRef,
    pub home: OpenWord<Home>,
    pub team: Option<TeamId>,
    /// The team's display name when cached locally.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_name: Option<String>,
    pub follow: OpenWord<Follow>,
    /// The folder's full path on this machine.
    pub folder: String,
    pub folder_state: OpenWord<FolderState>,
    pub missing: Option<MissingFiles>,
    pub repositories: Vec<RepositoryRef>,
    /// Repository-level details (git vs plain folder, remote, checkouts, cloud hooks).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repository_details: Vec<ProjectRepositoryDetail>,
    pub shortcuts: Vec<ShortcutView>,
    pub counts: FileCounts,
    pub last_sync_at: Option<Time>,
    /// Why sending stopped for the whole project, if it did.
    pub stopped: Option<ErrorDetail>,
    /// For a project of a team: whether what is saved or deleted in it here goes there by itself
    /// (`rules::project::sending`). `None` for one that is only on this machine, and from an older
    /// core.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sending: Option<OpenWord<Sending>>,
    /// For a project of this machine with files in it, one of whose repositories is in a team, and
    /// for one of a team in which something waits for a person's yes: the team a share would go to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share_to: Option<TeamRef>,
    /// For a project of this machine whose repository is in another project now, mostly one of
    /// its team: that project. The files here aren't in it. They stay here until a person shares
    /// them, and then go there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository_now_in: Option<ProjectRef>,
    /// Why the team refused the project's last share, while it is on this machine only again.
    /// Kept until the next share.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share_refused: Option<ErrorDetail>,
    pub actions: Vec<ActionView>,
}

impl LocalProjectView {
    /// Whether one of its repositories is still looked up ([`ProjectLink::LookedUp`]): its folder
    /// may not be the one that stays.
    pub fn is_looked_up(&self) -> bool {
        self.repository_details
            .iter()
            .filter_map(|r| r.link.as_ref())
            .any(|link| link.known() == Some(ProjectLink::LookedUp))
    }

    /// For a project of a team: what the person reads of a repository in it that is on this
    /// machine only (`rules::project::files_of_a_left_one`).
    pub fn files_of_a_left_one(&self) -> Option<String> {
        let sending = self.sending.as_ref()?.known()?;
        let team = self.team.as_ref()?;
        let in_the_team: Vec<&str> = self
            .repositories
            .iter()
            .filter(|r| matches!(r.home.known(), Some(Home::Joining | Home::Team)))
            .filter(|r| r.team.as_ref() == Some(team))
            .map(|r| r.name.as_str())
            .collect();
        Some(rules::project::files_of_a_left_one(
            &self.project.name,
            self.team_name.as_deref().unwrap_or(team.as_str()),
            sending,
            &in_the_team,
        ))
    }

    /// For a project of a team in which something waits for the person's yes, or that asks first:
    /// the team it would go to, and what the person reads (`rules::project::waits_for_a_yes`).
    pub fn waits_for_a_yes(&self) -> Option<(TeamRef, String)> {
        let sending = self.sending.as_ref()?.known()?;
        let team = match (&self.share_to, sending) {
            (Some(team), _) => team.clone(),
            (None, Sending::ByItself) => return None,
            (None, Sending::AsksFirst) => {
                let id = self.team.clone()?;
                let name = self.team_name.clone();
                TeamRef {
                    name: name.unwrap_or_else(|| id.as_str().to_owned()),
                    id,
                }
            }
        };
        let line = rules::project::waits_for_a_yes(&self.project.name, &team.name, sending);
        Some((team, line))
    }
}

/// A team, by id and name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TeamRef {
    pub id: TeamId,
    pub name: String,
}

/// A file as this machine has it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LocalFileView {
    pub id: ProjectFileId,
    pub path: String,
    pub visibility: OpenWord<Visibility>,
    pub word: OpenWord<FileWord>,
    pub held: Option<OpenWord<HeldBack>>,
    /// For `held = secret`: what kind of secret, as a phrase. Example: "an AWS access key".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<String>,
    /// The server's refusal, for `refused`.
    pub refused: Option<ErrorDetail>,
    pub size: Option<i64>,
    pub changed_at: Time,
    /// The path of the file a conflict copy was meant for.
    pub conflict_of: Option<String>,
    /// The SHA-256 of the content on disk: what a restore sends as `seen`.
    pub seen: Option<String>,
    /// The session whose saved plan this file is.
    #[serde(default)]
    pub plan_of: Option<SessionId>,
    /// For an open conflict copy: its file, who made it, and the answers a person may give.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy: Option<LocalCopyView>,
    /// What the file is and, for a file in the bucket, whether its bytes are on this machine.
    /// `None` from an older core, and for a file not sent yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stored: Option<Box<LocalStoredView>>,
}

/// An open conflict copy, as this machine sees it: the file it was meant for, whether this
/// machine made it, and the answers to the two versions (`rules::project_file::copy_answers`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LocalCopyView {
    /// The file the copy was meant for.
    pub original: ProjectFileId,
    /// This machine made the copy: its save came second, and the copy holds what it wrote.
    /// `false` when another machine made it, or when this machine can't tell.
    pub made_here: bool,
    /// Every answer, in the order drawn, each allowed or not.
    pub answers: Vec<CopyAnswerView>,
}

/// One answer to the two versions of a file, and whether it may be given now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CopyAnswerView {
    pub answer: OpenWord<CopyAnswer>,
    pub allowed: bool,
    /// Why not, in plain words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl From<CopyVerdict> for CopyAnswerView {
    fn from(v: CopyVerdict) -> CopyAnswerView {
        CopyAnswerView {
            answer: v.answer.into(),
            allowed: v.allowed,
            reason: v.reason.map(str::to_owned),
        }
    }
}

/// One content in this machine's history of a file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LocalFileVersion {
    pub n: i64,
    pub kind: OpenWord<VersionKind>,
    pub at: Time,
    pub made_by: OpenWord<VersionSource>,
    pub size: Option<i64>,
    pub server_version: Option<i64>,
    /// Its bytes are still in the blob folder.
    pub kept: bool,
}

/// `GET /v0/local/projects`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LocalProjects {
    pub projects: Vec<LocalProjectView>,
}

/// `GET /v0/local/projects/{project}/files`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LocalProjectFiles {
    pub project: ProjectRef,
    pub files: Vec<LocalFileView>,
    pub more: bool,
}

/// `GET /v0/local/projects/{project}/files/{file}/versions`, newest first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LocalFileVersions {
    pub file: LocalFileView,
    pub versions: Vec<LocalFileVersion>,
}

/// `GET /v0/local/projects/{project}/files/{file}/content`: file text preview for the desktop app.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LocalFileContent {
    pub file: LocalFileView,
    /// UTF-8 text content when readable as text; `None` when binary or unavailable.
    pub text: Option<String>,
    /// Total byte size on disk (or in the local blob cache).
    pub size: i64,
    /// True when `text` was cut at the preview byte cap.
    #[serde(default)]
    pub truncated: bool,
    /// True when the file contains NUL bytes or non-UTF-8 data.
    #[serde(default)]
    pub binary: bool,
}

/// One file of `local_project_files_delete`: its id, and what the person saw on disk
/// (`LocalFileView::seen`; `None` for a file over 1 MiB, whose bytes are never read).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LocalFileDeleteOne {
    pub file: ProjectFileId,
    pub seen: Option<String>,
}

/// `POST /v0/local/projects/{project}/files/delete`: the desktop app deletes several files of a
/// project from its folder at once (`rules::project_file::DELETE_MANY_MAX` at most), as a person
/// deleting them on disk would. Each file is removed and its delete recorded, and the core sends
/// it to the team: the one writer of the team's files from this machine. A file whose disk
/// changed since the person saw it is refused `stale`, and stays.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LocalFilesDelete {
    pub files: Vec<LocalFileDeleteOne>,
}

/// The answer for one file of `local_project_files_delete`: the file now (gone from the folder,
/// its delete waiting to be sent), or why it stays. Exactly one of `file` and `error` is set.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LocalFileDeleteResult {
    pub id: ProjectFileId,
    pub file: Option<LocalFileView>,
    pub error: Option<ErrorBody>,
}

/// `local_project_files_delete`: one result per file, in the order asked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LocalFilesDeleted {
    pub results: Vec<LocalFileDeleteResult>,
}

/// `POST …/files/{file}/restore` on the socket: write an old content as a new edit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LocalFileRestore {
    pub n: i64,
    /// The content on disk the person saw; `None`: no file.
    pub seen: Option<String>,
}

/// `POST …/files/{copy}/resolve` on the socket: a person's answer to the two versions of a file,
/// on its conflict copy. The core asks the team server, with the version of the file it has on
/// disk, and puts the answer in the folder; the answer is the file that stays (for keep both,
/// the copy, now a file of its own). A `stale` or `wrong_state` refusal changes nothing here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LocalFileResolve {
    pub answer: Word<CopyAnswer>,
}

/// `POST /v0/local/projects/{project}/folder`: the person's decision on a missing folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FolderDecision {
    pub decision: Word<FolderChoice>,
    /// The folder's state the person saw; another one now is `stale`.
    pub seen: Word<FolderState>,
}

/// `POST /v0/local/projects/{project}/follow`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FollowSet {
    pub follow: Word<Follow>,
}

/// `POST /v0/local/projects/{project}/share`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectShare {
    pub team: TeamId,
}

/// The socket event after anything changed for a project: `{"type":"files","project":"…"}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FilesEvent {
    pub project: ProjectId,
}

// ---- MCP tools (4.4) ----

/// `sync_files_list`.
/// An agent's input is guessed: a key this tool doesn't know is refused, never dropped.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FilesListInput {
    pub session: SessionHandle,
    /// Only paths that start with this. Example: "plans/".
    pub prefix: Option<String>,
    /// Another project's name, to list what a shortcut shows. Default: this repository's project.
    pub project: Option<String>,
}

/// One place of another project this session may read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ReadOnlyPlace {
    pub project: String,
    pub prefix: String,
}

/// One file, as a tool shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FileEntry {
    pub project: String,
    pub path: String,
    pub visibility: OpenWord<Visibility>,
    pub size: i64,
    pub changed_at: Time,
    pub word: OpenWord<FileWord>,
    /// Why it isn't sent, when it isn't.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held: Option<OpenWord<HeldBack>>,
    pub read_only: bool,
    /// Set for a conflict copy: the path it was meant for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict_of: Option<String>,
    /// The SHA-256 of the content on this machine: pass it as `seen` to write. For a file
    /// whose bytes are not on this machine, the SHA-256 of its newest version.
    pub seen: String,
    /// What the file is, and whether its bytes are on this machine. `None` from an older core.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stored: Option<EntryStored>,
    /// For a plan of this repository's project in `sync_files_list`. `None` for every other file
    /// and in every other answer, and from an older core.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<EntryPlan>,
}

/// A plan among the others of its project, as `rules::plan_order::listed` says it to an agent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EntryPlan {
    /// On one line, and cut when it is long.
    pub title: String,
    /// Where it stands: "Can start", "Can start; a session has it open", "In progress, 2 of 6
    /// done", "Waits for “plans/stock.md”".
    pub state: String,
}

/// What `sync_files_list` answers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FilesList {
    pub project: ProjectRef,
    /// The folder on this machine, as a full path. `None` when the project isn't kept here.
    pub folder: Option<String>,
    /// By their paths, but the plans that can start first, then those in progress, and those that
    /// are done last (`rules::plan_order::Turn`).
    pub files: Vec<FileEntry>,
    /// Other places this session may read.
    pub read_only: Vec<ReadOnlyPlace>,
    /// True when there were more than 500; narrow the prefix.
    pub more: bool,
}

/// `sync_file_read`.
/// An agent's input is guessed: a key this tool doesn't know is refused, never dropped.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FileReadInput {
    pub session: SessionHandle,
    pub path: String,
    /// Another project's name, to read what a shortcut shows. Default: this repository's project.
    pub project: Option<String>,
    /// A number from sync_file_history. Default: the content now.
    pub version: Option<i64>,
}

/// What `sync_file_read` answers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FileRead {
    pub file: FileEntry,
    /// Empty when `not_text` is set.
    pub text: String,
    /// For a file that isn't text: what it is, in place of its bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_text: Option<NotText>,
}

/// `sync_file_write`.
/// An agent's input is guessed: a key this tool doesn't know is refused, never dropped.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FileWriteInput {
    pub session: SessionHandle,
    pub path: String,
    /// The project to write in. Only this repository's project can be written: another one, a
    /// shortcut's, is refused (`not_allowed`). Default: this repository's project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    pub text: String,
    /// `seen` from your last read or list of this file. Leave out only for a new file.
    pub seen: Option<String>,
}

/// What `sync_file_write` answers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FileWritten {
    pub file: FileEntry,
    pub created: bool,
}

/// `sync_file_history`.
/// An agent's input is guessed: a key this tool doesn't know is refused, never dropped.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FileHistoryInput {
    pub session: SessionHandle,
    pub path: String,
    /// Another project's name, for a file a shortcut shows. Default: this repository's project.
    pub project: Option<String>,
    /// Also return this version's text.
    pub version: Option<i64>,
}

/// One version in `sync_file_history`, newest first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FileHistoryEntry {
    /// This machine's number for it: pass it as `version` to read it.
    pub version: i64,
    pub kind: OpenWord<VersionKind>,
    pub at: Time,
    pub made_by: OpenWord<VersionSource>,
    pub size: Option<i64>,
    /// Its SHA-256; `None` for a delete.
    pub seen: Option<String>,
}

/// What `sync_file_history` answers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FileHistory {
    pub file: FileEntry,
    pub versions: Vec<FileHistoryEntry>,
    pub text: Option<String>,
}

/// `sync_files_search`: plain text, found in the files this session may read.
/// An agent's input is guessed: a key this tool doesn't know is refused, never dropped.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FilesSearchInput {
    pub session: SessionHandle,
    /// The text to find, as it is written: not a pattern. Letter case is ignored.
    pub text: String,
    /// Only paths that start with this. Example: "plans/".
    pub prefix: Option<String>,
    /// Only this project: this repository's, or another one's name, for what a shortcut shows.
    /// Default: this repository's project and every place its shortcuts show.
    pub project: Option<String>,
    /// At most this many matches. Default and most: 50.
    pub limit: Option<i64>,
}

/// One line that holds the text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FileMatch {
    pub project: String,
    pub path: String,
    /// The line's number, from 1.
    pub line: i64,
    /// The line, cut around the text to a short piece.
    pub text: String,
    /// True for a file of another project, shown by a shortcut.
    pub read_only: bool,
}

/// What `sync_files_search` answers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FilesSearch {
    /// Newest file first; in a file, by line.
    pub matches: Vec<FileMatch>,
    /// True when not every match was sent, or not every file was read: narrow the text, the
    /// prefix or the project.
    pub more: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tool_input_with_a_key_the_tool_doesnt_know_is_refused() {
        // A write that names another project is a refusal, never a write into this one.
        let named = serde_json::json!({
            "session": "s_aaaaaa", "path": "design/logo.md", "project": "brand", "text": "x",
        });
        let input: FileWriteInput = serde_json::from_value(named).unwrap();
        assert_eq!(input.project.as_deref(), Some("brand"));
        // A key no tool has, in every file tool's input.
        let extra = |mut v: serde_json::Value| {
            v["projekt"] = "brand".into();
            v
        };
        let write = serde_json::json!({"session": "s_aaaaaa", "path": "a.md", "text": "x"});
        let read = serde_json::json!({"session": "s_aaaaaa", "path": "a.md"});
        let list = serde_json::json!({"session": "s_aaaaaa"});
        assert!(serde_json::from_value::<FileWriteInput>(write.clone()).is_ok());
        assert!(serde_json::from_value::<FileWriteInput>(extra(write)).is_err());
        assert!(serde_json::from_value::<FileReadInput>(extra(read.clone())).is_err());
        assert!(serde_json::from_value::<FileHistoryInput>(extra(read)).is_err());
        assert!(serde_json::from_value::<FilesListInput>(extra(list)).is_err());
        let search = serde_json::json!({"session": "s_aaaaaa", "text": "csv"});
        assert!(serde_json::from_value::<FilesSearchInput>(search.clone()).is_ok());
        assert!(serde_json::from_value::<FilesSearchInput>(extra(search)).is_err());
    }
}

use rules::{project_file::PlanDelivery, session::Agent};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PlanVisit {
    pub file: ProjectFileId,
    pub session: SessionId,
    pub agent: OpenWord<Agent>,
    pub started_at: Time,
    pub last_event_at: Time,
    pub ended_at: Option<Time>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PlanComputer {
    pub machine: MachineRef,
    pub agents: Vec<OpenWord<Agent>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PlanLaunch {
    pub id: LaunchId,
    pub machine: MachineId,
    pub file: ProjectFileId,
    pub path: String,
    pub version: i32,
    pub sha256: String,
    pub agent: OpenWord<Agent>,
    pub delivery: OpenWord<PlanDelivery>,
    pub expires_at: Time,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PlanActivity {
    pub history: Vec<PlanVisit>,
    pub computers: Vec<PlanComputer>,
    pub launches: Vec<PlanLaunch>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PlanLaunchPut {
    pub machine: MachineId,
    pub version: i32,
    pub agent: Word<Agent>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PlanLaunchPoll {
    pub consent: LaunchId,
    pub agents: Vec<Word<Agent>>,
    pub receipt: Option<PlanReceipt>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PlanReceipt {
    pub id: LaunchId,
    pub opened: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PlanInbox {
    pub launch: Option<PlanLaunch>,
}
