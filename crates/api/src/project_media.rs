//! Big project files and what a file is: the shapes of uploads to the bucket, links, previews,
//! facts, a file's presence on a machine, and the agent tools that look at a file without its
//! bytes. Every number, state and word is `rules::project_upload`, `rules::project_media` and
//! `rules::project_presence`; the older shapes of project files are in [`crate::project`].
//!
//! Every field added to an older shape is optional, so an older client and an older server keep
//! reading the newer one's JSON (and the other way round).

use crate::common::*;
use crate::project::{FileEntry, ProjectFileVersionView, ProjectFileView, ProjectFileWritten};
use crate::word::{OpenWord, Word};
use rules::project_file::Place;
use rules::project_media::{FileKind, PreviewSize, PreviewState};
use rules::project_presence::{
    FetchFailure, Presence, PresenceAction, PresenceVerdict, TransferDirection,
};
use rules::project_upload::UploadStatus;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

// ---- What a version is ----

/// What a sender says about a file: `rules::project_media::Facts`, bounded by
/// `rules::project_media::check_facts`. Each is left out when not known or not of its kind.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FileFacts {
    /// A picture's or a video's width, in pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<i64>,
    /// A video's or a sound's length, in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    /// A PDF's pages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pages: Option<i64>,
}

impl FileFacts {
    /// The facts as `rules` checks and words them.
    pub fn rules(&self) -> rules::project_media::Facts {
        rules::project_media::Facts {
            width: self.width,
            height: self.height,
            duration_ms: self.duration_ms,
            pages: self.pages,
        }
    }
}

impl From<rules::project_media::Facts> for FileFacts {
    fn from(f: rules::project_media::Facts) -> FileFacts {
        FileFacts {
            width: f.width,
            height: f.height,
            duration_ms: f.duration_ms,
            pages: f.pages,
        }
    }
}

/// Where one version's bytes are and what they are. On [`ProjectFileView`] (its newest
/// version) and [`ProjectFileVersionView`]; `None` there for a delete, and from an older server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct StoredView {
    /// `rules::project_file::place_for` its size. A client reads it from the list or the changes
    /// feed and knows, without fetching anything, that the bytes are in the bucket: read them
    /// through `project_file_link`, never `project_file`.
    pub place: OpenWord<Place>,
    /// Read by the server from the first bytes (`rules::project_media::sniff`). `None` for a
    /// version made before kinds were read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<OpenWord<FileKind>>,
    /// Such as `image/png`; with `kind`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
    /// What its sender said about it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facts: Option<FileFacts>,
    /// Its previews (`rules::project_media::PreviewState`); with `kind`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<OpenWord<PreviewState>>,
}

/// A project's bytes in the bucket, on [`crate::project::ProjectView`]. The team's limit is the
/// only one: there is no limit per project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BucketUse {
    /// This project's bytes in the bucket: its kept big versions and its open uploads.
    pub bytes: i64,
    /// The team's, every project counted (`rules::project_upload::check_bucket_room`).
    pub team_bytes: i64,
    /// `rules::project_upload::MAX_TEAM_BUCKET_BYTES`.
    pub team_max_bytes: i64,
}

/// A team's room for project files, on [`crate::project::Projects`]: the database's and the
/// bucket's, counted apart. Previews are not counted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TeamFilesUse {
    pub stored_bytes: i64,
    /// `rules::project_file::MAX_TEAM_BYTES`.
    pub max_stored_bytes: i64,
    pub bucket_bytes: i64,
    /// `rules::project_upload::MAX_TEAM_BUCKET_BYTES`.
    pub max_bucket_bytes: i64,
}

// ---- Uploads (server routes) ----

/// `PUT …/files/{file}/uploads/{write}`: begin sending a file over 1 MiB to the bucket. The
/// write id is the upload's id, the version's id and the retry key: sending the same begin again
/// answers the same upload with fresh links (`rules::project_upload::upload_begin`), or, once it
/// was committed, what the commit answered. The server checks the path and who may write there,
/// as for `project_file_write`, holds `size` bytes of the team's bucket in the same transaction,
/// and opens the upload in the bucket.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectFileUploadBegin {
    pub path: String,
    /// The version the caller saw. 0: none. Read again at commit: an old base then makes a
    /// conflict copy that keeps the uploaded bytes.
    pub base_version: i64,
    /// Over `rules::project_file::MAX_FILE_BYTES`, at most `TOP_FILE_BYTES`.
    pub size: i64,
    /// SHA-256 of the bytes, lower-case hex. The server never checks it; every reader does.
    pub sha256: String,
    pub executable: bool,
    pub session: Option<SessionId>,
    /// What the sender read from the file, such as a picture's size. The kind is not sent: the
    /// server reads it from the first bytes at commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facts: Option<FileFacts>,
}

/// A header a link must be sent with, exactly as given (it is part of the link's signature).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LinkHeader {
    pub name: String,
    pub value: String,
}

/// The link of one piece: `PUT` bytes `start..end` (end not included,
/// `rules::project_upload::piece_range`) to `url`. One request is piece 1, the whole file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PieceLink {
    /// From 1.
    pub number: i64,
    pub start: i64,
    pub end: i64,
    pub url: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub headers: Vec<LinkHeader>,
}

/// A piece the bucket has, with the tag it answered.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PieceReceived {
    pub number: i64,
    pub tag: String,
    pub size: i64,
}

/// One upload.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FileUploadView {
    pub write: FileWriteId,
    pub file: ProjectFileId,
    pub path: String,
    pub base_version: i64,
    pub size: i64,
    pub sha256: String,
    pub executable: bool,
    /// `rules::project_upload::upload_status`, read now.
    pub status: OpenWord<UploadStatus>,
    /// 0: one request (`rules::project_upload::Sending::OneRequest`); else how many pieces.
    pub pieces: i64,
    /// `rules::project_upload::PIECE_BYTES`; the whole size for one request.
    pub piece_bytes: i64,
    pub begun_at: Time,
    /// When a begun upload stops holding space (`rules::project_upload::abandon_at`).
    pub abandon_at: Time,
    /// The pieces the bucket has now, as it says: a sender back after a break sends only the
    /// others. Empty for one request, and once committed or abandoned.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub received: Vec<PieceReceived>,
}

/// The answer of `project_file_upload`, `project_file_upload_read` and
/// `project_file_upload_abandon` (each `One<ProjectFileUpload>`, `ProjectFileUploadAnswer`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectFileUpload {
    pub upload: FileUploadView,
    /// For a begun upload's begin: a link for every piece, fresh each time it is asked. Empty
    /// otherwise.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<PieceLink>,
    /// When the links stop working (`rules::project_upload::LINK_LIFE` after they were made).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub links_expire_at: Option<Time>,
    /// For a committed upload begun or read again: what its commit wrote. A commit that made a
    /// conflict copy is answered as the commit was: 409 `stale` with the file and the copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub written: Option<ProjectFileWritten>,
}

/// A piece the sender sent, and the tag the bucket answered.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PieceTag {
    pub number: i64,
    pub tag: String,
}

/// `POST …/files/{file}/uploads/{write}/commit`: every piece is sent. The server joins the
/// pieces, asks the bucket the object's size, refuses another size than the begin said (and
/// deletes the object), reads the first bytes for the kind, and writes the version as
/// `project_file_write` would: the answer is `ProjectFileWrittenAnswer`, or 409 `stale` with
/// the conflict copy that keeps the uploaded bytes. A retry answers the same.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectFileUploadCommit {
    /// Every piece's tag, in order. Empty for one request.
    #[serde(default)]
    pub pieces: Vec<PieceTag>,
}

// ---- Links (server route) ----

/// `GET …/files/{file}/link?version=&preview=&download=`: a link to one version's bytes in the
/// bucket, or to one of its previews, after the same check as a read. `version`: the number;
/// default the newest. `preview`: `large` or `small`. `download=true`: an attachment even for a
/// kind shown inline. A version kept in the database has no link to its bytes: it is read with
/// `project_file`, as before (`wrong_state` here); its previews have links.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectFileLink {
    pub file: ProjectFileId,
    pub version: i64,
    /// Set for a preview's link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<OpenWord<PreviewSize>>,
    pub url: String,
    pub expires_at: Time,
    /// Of what the link gives: the version's bytes, or the preview's.
    pub size: i64,
    /// The version's SHA-256: check it after a download. `None` for a preview.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    pub kind: OpenWord<FileKind>,
    /// Of what the link gives: a preview's is `image/jpeg`.
    pub media_type: String,
    /// The link shows it in the page (`rules::project_media::serve`); else it downloads.
    pub inline: bool,
    /// The `Content-Type` the bucket answers with.
    pub content_type: String,
}

// ---- Previews (server routes) ----

/// One preview to send.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PreviewSend {
    pub size: Word<PreviewSize>,
    /// At most `rules::project_media::PreviewSize::max_bytes`.
    pub bytes: i64,
    pub sha256: String,
}

/// `PUT …/files/{file}/versions/{version}/previews`: a machine or browser that has a picture's
/// bytes (any size, in the database or the bucket, made by anyone) asks to send its previews.
/// The server checks a read, and `rules::project_media::may_send_previews`: for previews
/// already ready the answer has no links. Asking again gives fresh links.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectFilePreviewsBegin {
    /// Every size `rules::project_media::previews_for` names.
    pub previews: Vec<PreviewSend>,
}

/// The link of one preview: `PUT` the JPEG to `url`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PreviewLink {
    pub size: OpenWord<PreviewSize>,
    pub url: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub headers: Vec<LinkHeader>,
}

/// The answer of `project_file_previews` (`ProjectFilePreviewsAnswer`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectFilePreviews {
    pub version: ProjectFileVersionView,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<PreviewLink>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub links_expire_at: Option<Time>,
}

/// `POST …/files/{file}/versions/{version}/previews/commit`: the previews are sent, or could not
/// be made; and the facts the sender read. The server checks each preview in the bucket
/// (`rules::project_media::check_preview`) and moves the state with
/// `rules::project_media::preview_step`. Facts are kept only when the version has none yet, and
/// pass `rules::project_media::check_facts`; they may be sent for any kind, previews or not. The
/// answer is the version (`ProjectFileVersionViewAnswer`). A retry answers the same.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectFilePreviewsCommit {
    /// `true`: every preview is sent. `false`: they could not be made (failed). Left out: only
    /// facts are sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub made: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facts: Option<FileFacts>,
}

// ---- The local core's socket ----

/// One action about where a big file is (`rules::project_presence::presence_actions`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PresenceActionView {
    pub action: OpenWord<PresenceAction>,
    pub allowed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl From<PresenceVerdict> for PresenceActionView {
    fn from(v: PresenceVerdict) -> PresenceActionView {
        PresenceActionView {
            action: v.action.into(),
            allowed: v.allowed,
            reason: v.reason.map(str::to_owned),
        }
    }
}

/// The bytes of one big file going between this machine and the bucket.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LocalTransferView {
    pub project: ProjectId,
    pub file: ProjectFileId,
    pub path: String,
    pub direction: OpenWord<TransferDirection>,
    pub done_bytes: i64,
    pub total_bytes: i64,
    pub started_at: Time,
}

/// What a file of this machine is and where its bytes are, on [`crate::project::LocalFileView`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LocalStoredView {
    pub place: OpenWord<Place>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<OpenWord<FileKind>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facts: Option<FileFacts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<OpenWord<PreviewState>>,
    /// A preview picture kept on this machine, as a full path: a screen or an agent reads it
    /// from disk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_path: Option<String>,
    /// For a file in the bucket. A file in the database is always here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presence: Option<OpenWord<Presence>>,
    /// Get, Free and Cancel, each allowed or not; empty for a file in the database.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<PresenceActionView>,
    /// Its bytes going now, if they are.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transfer: Option<LocalTransferView>,
    /// The team's newest version could not be fetched, for good; it isn't fetched by itself
    /// again until a newer one comes. Get tries again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetch_failed: Option<FetchFailedView>,
}

/// Why this machine stopped fetching one version of a big file
/// (`rules::project_presence::FetchFailure`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FetchFailedView {
    pub version: i64,
    pub why: OpenWord<FetchFailure>,
    /// The reason in plain words: the word's label.
    pub line: String,
}

impl FetchFailedView {
    pub fn new(version: i64, why: FetchFailure) -> FetchFailedView {
        use rules::ClosedList;
        FetchFailedView {
            version,
            why: why.into(),
            line: why.label().to_owned(),
        }
    }
}

/// `POST /v0/local/projects/{project}/files/put`: save a file from anywhere on this machine
/// into the project at `path`, any size up to the top. The core copies it (a big one as a
/// stream, never whole in memory), records it, and sends it: in a write up to 1 MiB, in an
/// upload above. The answer is the file now; its transfer shows how far the upload is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LocalFilePut {
    /// The file to copy, as a full path on this machine.
    pub from: String,
    /// Its path in the project.
    pub path: String,
    /// To replace a file: the SHA-256 the person saw (`LocalFileView::seen`, or the version's
    /// for a file not on this machine). Left out for a new path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen: Option<String>,
}

/// `GET /v0/local/transfers`: every transfer of big files on this machine now, oldest first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LocalTransfers {
    pub transfers: Vec<LocalTransferView>,
}

/// `GET /v0/local/files/settings`: this machine's settings of project files.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LocalFilesSettings {
    pub version: i64,
    /// Fetch a file in the bucket by itself up to this many bytes
    /// (`rules::project_presence::FETCH_UP_TO_DEFAULT`).
    pub fetch_up_to: i64,
    /// `rules::project_presence::FETCH_UP_TO_MIN` and `FETCH_UP_TO_MAX`, for the screen.
    pub fetch_up_to_min: i64,
    pub fetch_up_to_max: i64,
}

/// `PUT /v0/local/files/settings`. Another `seen_version` than the one now is `stale`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LocalFilesSettingsChange {
    pub seen_version: i64,
    /// `rules::project_presence::check_fetch_up_to`.
    pub fetch_up_to: i64,
}

// ---- Agent tools ----

/// What a file is, on a tool's [`FileEntry`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EntryStored {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<OpenWord<FileKind>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facts: Option<FileFacts>,
    /// For a file in the bucket: whether it is in the folder. `not_here`: sync_file_get puts it
    /// there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presence: Option<OpenWord<Presence>>,
    /// A preview picture on this machine, as a full path, that an agent can open itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_path: Option<String>,
    /// The team's newest version could not be fetched, for good: why, in plain words.
    /// sync_file_get tries again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetch_failed: Option<FetchFailedView>,
}

/// What `sync_file_read` answers in place of text for a file that isn't text. Its `text` is
/// then empty.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NotText {
    pub kind: OpenWord<FileKind>,
    pub media_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facts: Option<FileFacts>,
    /// `rules::project_media::not_text_line`.
    pub line: String,
}

/// `sync_file_look`.
/// An agent's input is guessed: a key this tool doesn't know is refused, never dropped.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FileLookInput {
    pub session: SessionHandle,
    pub path: String,
    /// Another project's name, for what a shortcut shows. Default: this repository's project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// A number from sync_file_history. Default: the file now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<i64>,
    /// The preview to see: `large` (1568 px on the long side, the default) or `small` (256 px).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<Word<PreviewSize>>,
}

/// The picture a look answers with. Its bytes are an `image` block of the tool's result
/// ([`crate::mcp::ToolContent::Image`]), not in this JSON.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LookImage {
    pub size: OpenWord<PreviewSize>,
    pub media_type: String,
    pub bytes: i64,
}

/// What `sync_file_look` answers: the facts as one line, and for a picture with a ready preview,
/// the preview as an image block beside this JSON.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FileLook {
    pub file: FileEntry,
    /// `rules::project_media::facts_line`.
    pub line: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<LookImage>,
}

/// `sync_file_get`.
/// An agent's input is guessed: a key this tool doesn't know is refused, never dropped.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FileGetInput {
    pub session: SessionHandle,
    pub path: String,
    /// Another project's name, for what a shortcut shows. Default: this repository's project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

/// What `sync_file_get` answers: the file, and its full path on disk once it is here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FileGot {
    pub file: FileEntry,
    /// Set once the file is in the folder; until then its presence is `coming`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_path: Option<String>,
    /// In a cloud sandbox, which fetches no big file by itself: the command to run in the
    /// shell to fetch it now (`rules::project_presence::sandbox_get_command`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
}

/// The connector's `sync_file_look`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoteFileLookInput {
    pub team: TeamId,
    pub project: ProjectId,
    pub path: String,
    /// A version from sync_file_history. Default: the newest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<i64>,
    /// `large` (the default) or `small`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<Word<PreviewSize>>,
}

/// What the connector's `sync_file_look` answers, with the preview as an image block.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RemoteFileLook {
    pub file: ProjectFileView,
    /// The version looked at.
    pub version: i64,
    pub line: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<LookImage>,
}

/// The connector's `sync_file_link`: the team server's `project_file_link`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoteFileLinkInput {
    pub team: TeamId,
    pub project: ProjectId,
    pub path: String,
    /// A version from sync_file_history. Default: the newest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<i64>,
    /// A picture's preview instead of the file: `large` or `small`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<Word<PreviewSize>>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::{LocalFileView, ProjectFileVersionView, ProjectView};

    #[test]
    fn facts_go_both_ways() {
        let f = FileFacts {
            width: Some(10),
            height: Some(20),
            duration_ms: None,
            pages: None,
        };
        assert_eq!(FileFacts::from(f.rules()), f);
        assert_eq!(
            serde_json::to_value(&f).unwrap(),
            serde_json::json!({"width": 10, "height": 20})
        );
    }

    #[test]
    fn every_new_example_reads_back_as_it_was_written() {
        use crate::requests::One;
        fn again<T: serde::de::DeserializeOwned + Serialize>(
            json: &serde_json::Value,
        ) -> serde_json::Value {
            serde_json::to_value(serde_json::from_value::<T>(json.clone()).unwrap()).unwrap()
        }
        let all = crate::examples::all();
        let mut seen = 0;
        for e in &all {
            let back = match e.name.as_str() {
                "project_file.picture" => again::<One<ProjectFileView>>(&e.json),
                "project_file_version.picture" => again::<One<ProjectFileVersionView>>(&e.json),
                "project_file_upload_begin" => again::<ProjectFileUploadBegin>(&e.json),
                "project_file_upload_commit" => again::<ProjectFileUploadCommit>(&e.json),
                n if n.starts_with("project_file_upload.") => {
                    again::<One<ProjectFileUpload>>(&e.json)
                }
                "project_file_link" | "project_file_link.preview" => {
                    again::<One<ProjectFileLink>>(&e.json)
                }
                "project_file_previews_begin" => again::<ProjectFilePreviewsBegin>(&e.json),
                "project_file_previews" => again::<One<ProjectFilePreviews>>(&e.json),
                "project_file_previews_commit" => again::<ProjectFilePreviewsCommit>(&e.json),
                n if n.starts_with("local.file.") => {
                    again::<One<crate::project::LocalFileView>>(&e.json)
                }
                "local.file_put" => again::<LocalFilePut>(&e.json),
                "local.transfers" => again::<One<LocalTransfers>>(&e.json),
                "local.files_settings" => again::<One<LocalFilesSettings>>(&e.json),
                "local.files_settings_change" => again::<LocalFilesSettingsChange>(&e.json),
                "files_list.big" => again::<crate::project::FilesList>(&e.json),
                "file_read.not_text" => again::<crate::project::FileRead>(&e.json),
                "file_look" => again::<FileLook>(&e.json),
                "tool_result.file_look" => again::<crate::mcp::ToolResult>(&e.json),
                n if n.starts_with("file_got.") => again::<FileGot>(&e.json),
                "remote_file_look" => again::<RemoteFileLook>(&e.json),
                "remote_file_read.not_text" => again::<crate::connector::RemoteFileRead>(&e.json),
                "error.team_bucket_full" | "error.upload_size_differs" | "error.upload_expired" => {
                    again::<crate::error::ErrorBody>(&e.json)
                }
                _ => continue,
            };
            assert_eq!(back, e.json, "{}", e.name);
            seen += 1;
        }
        // 2 views, 2 upload requests, 5 uploads, 2 links, 3 previews, 6 local files,
        // 4 local others, 3 tools, 1 tool result, 3 gets, 2 remote, 3 errors.
        assert_eq!(seen, 36);
        let example = |name: &str| &all.iter().find(|e| e.name == name).unwrap().json;
        // The words a reader needs are there.
        assert_eq!(example("project_file.picture")["stored"]["place"], "bucket");
        assert_eq!(example("project_file.live")["stored"]["place"], "database");
        assert_eq!(
            example("project_file_upload.pieces")["links"][4]["end"],
            83_886_080
        );
        assert_eq!(
            example("local.file.coming")["stored"]["transfer"]["direction"],
            "getting"
        );
        assert_eq!(
            example("local.file.sending")["stored"]["actions"][1]["reason"],
            rules::project_presence::UNSENT_NOT_FREED
        );
        assert_eq!(
            example("error.team_bucket_full")["error"]["code"],
            "quota_full"
        );
        assert_eq!(
            example("tool_result.file_look")["content"][1]["mimeType"],
            "image/jpeg"
        );
    }

    #[test]
    fn older_json_still_reads_and_newer_json_reads_in_an_older_shape() {
        // Every example written before big files, read with today's shapes: the new fields are
        // left out and read as none.
        let all = crate::examples::all();
        let example = |name: &str| {
            all.iter()
                .find(|e| e.name == name)
                .unwrap_or_else(|| panic!("{name}"))
                .json
                .clone()
        };
        let strip = |mut v: serde_json::Value, keys: &[&str]| {
            fn walk(v: &mut serde_json::Value, keys: &[&str]) {
                match v {
                    serde_json::Value::Object(m) => {
                        for k in keys {
                            m.remove(*k);
                        }
                        m.values_mut().for_each(|x| walk(x, keys));
                    }
                    serde_json::Value::Array(a) => a.iter_mut().for_each(|x| walk(x, keys)),
                    _ => {}
                }
            }
            walk(&mut v, keys);
            v
        };
        let old = strip(example("project_file.live"), &["stored"]);
        let back: crate::requests::One<ProjectFileView> = serde_json::from_value(old).unwrap();
        assert!(back.view.stored.is_none());
        let old = strip(example("project.active"), &["bucket"]);
        let back: crate::requests::One<ProjectView> = serde_json::from_value(old).unwrap();
        assert!(back.view.bucket.is_none());
        let old = strip(example("project_file_versions"), &["stored"]);
        let back: crate::requests::One<crate::project::ProjectFileVersions> =
            serde_json::from_value(old).unwrap();
        assert!(back.view.versions.iter().all(|v| v.stored.is_none()));
        let old = strip(example("local.project_files"), &["stored"]);
        let back: crate::requests::One<crate::project::LocalProjectFiles> =
            serde_json::from_value(old).unwrap();
        assert!(back.view.files.iter().all(|f| f.stored.is_none()));
        let old = strip(example("local.projects"), &["not_here"]);
        let back: crate::requests::One<crate::project::LocalProjects> =
            serde_json::from_value(old).unwrap();
        assert_eq!(back.view.projects[0].counts.not_here, 0);
        let mut old = strip(example("projects"), &["bucket"]);
        old.as_object_mut().unwrap().remove("team");
        let back: crate::requests::One<crate::project::Projects> =
            serde_json::from_value(old).unwrap();
        assert!(back.view.team.is_none());
        let new: crate::project::FilesList = serde_json::from_value(example("files_list")).unwrap();
        assert!(new.files.iter().any(|f| f.plan.is_some()));
        let old = strip(example("files_list"), &["stored", "plan"]);
        let back: crate::project::FilesList = serde_json::from_value(old).unwrap();
        assert!(back.files.iter().all(|f| f.plan.is_none()));
        // An entry says nothing of what holds a file when nothing does. rondun 0.2.19 to 0.2.21
        // reads that, in the shape it had, but not an entry without `read_only`.
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct OldEntry {
            held: Option<crate::OpenWord<rules::project_file::HeldBack>>,
            read_only: bool,
            conflict_of: Option<String>,
        }
        for entry in example("files_list")["files"].as_array().unwrap() {
            assert!(entry.get("held").is_none(), "{entry}");
            assert!(entry.get("conflict_of").is_none(), "{entry}");
            let old: OldEntry = serde_json::from_value(entry.clone()).unwrap();
            assert!(old.held.is_none() && old.conflict_of.is_none());
            let without = strip(entry.clone(), &["read_only"]);
            assert!(serde_json::from_value::<OldEntry>(without).is_err());
        }
        let old = strip(example("file_read"), &["not_text"]);
        let back: crate::project::FileRead = serde_json::from_value(old).unwrap();
        assert!(back.not_text.is_none());
        // A newer answer, read by an older client: an older shape has no `deny_unknown_fields`
        // on answers, so the new fields are ignored. Shown here with the same shapes minus the
        // new fields.
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct OldVersion {
            version: i64,
            size: Option<i64>,
        }
        let new = example("project_file.picture");
        let _: OldVersion = serde_json::from_value(new).unwrap();
        let _: crate::requests::One<ProjectFileVersionView> =
            serde_json::from_value(example("project_file_version.picture")).unwrap();
        let _: crate::requests::One<LocalFileView> =
            serde_json::from_value(example("local.file.not_here")).unwrap();
    }
}
