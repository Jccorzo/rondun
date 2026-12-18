//! Big project files in the test server: uploads to the bucket, links to a version's bytes or
//! its previews, previews sent by a machine (routes of `api::project_media`), and a fake bucket
//! that answers those links at `/files-bucket/`.
//!
//! Every decision is `rules`', as the server takes it: `upload_begin`, `upload_step`,
//! `upload_commit` (the write table), `check_bucket_room`, `may_send_previews`, `check_preview`,
//! `preview_step`, `check_facts`, `sniff`, `serve`. The routes answer 404 until a test calls
//! [`FakeServer::use_bucket`]: an older server, or one without a bucket, which also leaves
//! `ProjectView::bucket` and every `stored` view out.
//!
//! The bucket keeps to what the core depends on:
//!
//! - a link works until `rules::project_upload::LINK_LIFE` after it was given, by the fake
//!   clock: later it answers 403, as a bucket answers an expired signature; a `PUT` link signs
//!   its one header, `Content-Length`: a body of another length is refused with 403 too;
//! - a piece's `PUT` answers its tag in `ETag`; a commit joins the pieces the bucket has, not
//!   the tags it names: a piece missing finds no object (`found: None`);
//! - a `GET` takes `Range: bytes=a-b` or `bytes=a-` and answers 206;
//! - [`FakeServer::cut_next_bucket_put`] closes the next `PUT` without keeping it, and
//!   [`FakeServer::cut_next_bucket_get`] ends the next `GET` after some bytes: a connection
//!   broken mid-way.

use super::files::{Target, Version, one, sha_hex};
use super::{Answer, Caller, FakeServer, FeedBody, World, refusal};
use crate::FakeClock;
use api::project::ProjectFileWritten;
use api::project_media::*;
use api::requests::One;
use api::*;
use http_body_util::{BodyExt, Either, Full};
use hyper::body::{Bytes, Incoming};
use hyper::{Request, Response};
use rules::project_file::{self as pf, FileState, Place, VersionKind, Visibility};
use rules::project_media::{
    self as pm, FileKind, PREVIEW_MEDIA_TYPE, PreviewMove, PreviewSize, PreviewState,
};
use rules::project_upload::{
    self as pu, LINK_LIFE, MAX_TEAM_BUCKET_BYTES, Sending, UploadAgain, UploadBegin,
    UploadBeginFacts, UploadCommitFacts, UploadMove, UploadState, UploadStatus,
};
use rules::{ClosedList, Code, Millis, Refusal};
use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;

/// What a version is, read from its first bytes, and what its sender said.
#[derive(Clone, Debug)]
pub(super) struct Meta {
    pub kind: FileKind,
    pub media_type: String,
    pub facts: Option<FileFacts>,
    pub preview: PreviewState,
}

impl Meta {
    pub(super) fn of(bytes: &[u8]) -> Meta {
        let s = pm::sniff(&bytes[..bytes.len().min(pm::SNIFF_BYTES)]);
        Meta {
            kind: s.kind,
            media_type: s.media_type.to_owned(),
            facts: None,
            preview: pm::first_preview_state(s.kind, s.media_type),
        }
    }
}

/// One upload.
pub(super) struct Upload {
    project: ProjectId,
    file: ProjectFileId,
    path: String,
    base: i64,
    size: i64,
    sha256: String,
    executable: bool,
    facts: Option<FileFacts>,
    state: UploadState,
    begun_at: Millis,
    user: UserId,
    machine: Option<MachineId>,
    /// The pieces in the bucket: their tags and bytes.
    pieces: BTreeMap<u32, (String, Vec<u8>)>,
    /// What its commit answered.
    answer: Option<Answer>,
}

impl Upload {
    fn status(&self, now: Millis) -> UploadStatus {
        pu::upload_status(self.state, pu::upload_time_left(self.begun_at, now))
    }

    fn sending(&self) -> Sending {
        pu::sending(self.size as u64).expect("a begun upload has a size")
    }
}

#[derive(Clone, Copy, Debug)]
enum Cut {
    Put,
    Get {
        after: usize,
    },
    /// The next `PUT` is answered 403, as a link that ran out.
    Expire,
}

/// One request to the fake bucket, as a test reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BucketRequest {
    pub method: String,
    /// The path after `/files-bucket/`, without the query: `upload/<write>/<n>` or
    /// `object/<name>`.
    pub path: String,
    pub range: Option<String>,
    /// The bytes sent (`PUT`) or answered (`GET`).
    pub bytes: usize,
    pub status: u16,
}

/// An upload as a test reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerUpload {
    pub write: FileWriteId,
    pub file: ProjectFileId,
    pub path: String,
    pub size: i64,
    pub state: UploadState,
    /// The pieces the bucket has.
    pub pieces: Vec<u32>,
}

/// The bucket's side of the test server.
#[derive(Default)]
pub(super) struct Big {
    /// Set by [`FakeServer::use_bucket`].
    pub on: bool,
    uploads: HashMap<FileWriteId, Upload>,
    /// Bytes counted in a team's bucket beyond its files (`fill_team_bucket`).
    filled: HashMap<TeamId, i64>,
    cut: Option<Cut>,
    /// Every `GET` of an object sends this many bytes, then waits this long, and so on.
    pace: Option<(usize, std::time::Duration)>,
    /// Runs when the next `PUT` to the bucket has arrived, before it is answered.
    on_put: Option<Box<dyn FnOnce() + Send>>,
    log: Vec<BucketRequest>,
}

fn not_found() -> Answer {
    refusal(Refusal::new(Code::NotFound))
}

impl World {
    pub(super) fn stored_view(&self, v: &Version) -> Option<StoredView> {
        if !self.files.big.on {
            return None;
        }
        let m = v.meta.as_ref()?;
        Some(StoredView {
            place: if v.object.is_some() {
                Place::Bucket
            } else {
                Place::Database
            }
            .into(),
            kind: Some(m.kind.into()),
            media_type: Some(m.media_type.clone()),
            facts: m.facts.clone(),
            preview: Some(m.preview.into()),
        })
    }

    fn project_bucket_bytes(&self, project: &ProjectId, now: Option<Millis>) -> i64 {
        // Every distinct object of a kept version: a conflict copy names its original's.
        let kept: i64 = self
            .files
            .files
            .values()
            .filter(|f| &f.project == project)
            .flat_map(|f| &f.versions)
            .filter(|v| !v.purged)
            .filter_map(|v| v.object.as_ref().map(|o| (o, v.size)))
            .collect::<HashMap<_, _>>()
            .values()
            .sum();
        let held: i64 = self
            .files
            .big
            .uploads
            .values()
            .filter(|u| &u.project == project)
            .filter(|u| match now {
                Some(now) => pu::holds_space(u.status(now)),
                None => u.state == UploadState::Begun,
            })
            .map(|u| u.size)
            .sum();
        kept + held
    }

    fn team_bucket_bytes(&self, team: &TeamId, now: Option<Millis>) -> i64 {
        let ids: Vec<&ProjectId> = self
            .files
            .projects
            .iter()
            .filter(|(_, p)| &p.team == team)
            .map(|(id, _)| id)
            .collect();
        ids.iter()
            .map(|id| self.project_bucket_bytes(id, now))
            .sum::<i64>()
            + self.files.big.filled.get(team).copied().unwrap_or(0)
    }

    pub(super) fn bucket_use(&self, project: &ProjectId) -> Option<BucketUse> {
        if !self.files.big.on {
            return None;
        }
        let team = &self.files.projects[project].team;
        Some(BucketUse {
            bytes: self.project_bucket_bytes(project, None),
            team_bytes: self.team_bucket_bytes(team, None),
            team_max_bytes: MAX_TEAM_BUCKET_BYTES,
        })
    }

    /// A link to the fake bucket, good until `LINK_LIFE` from now. A `PUT` link is for
    /// exactly `length` bytes: its one header is that `Content-Length`, signed in the URL.
    fn bucket_url(
        &self,
        path: &str,
        now: Millis,
        length: Option<i64>,
    ) -> (String, Vec<LinkHeader>) {
        let expires = (now + LINK_LIFE).0;
        match length {
            None => (
                format!("{}/files-bucket/{path}?expires={expires}", self.url),
                Vec::new(),
            ),
            Some(n) => (
                format!(
                    "{}/files-bucket/{path}?expires={expires}&length={n}",
                    self.url
                ),
                vec![LinkHeader {
                    name: "Content-Length".to_owned(),
                    value: n.to_string(),
                }],
            ),
        }
    }

    fn upload_view(&self, write: &FileWriteId, now: Millis) -> FileUploadView {
        let u = &self.files.big.uploads[write];
        let status = u.status(now);
        let (pieces, piece_bytes) = match u.sending() {
            Sending::OneRequest => (0, u.size),
            Sending::Pieces { count } => (i64::from(count), pu::PIECE_BYTES as i64),
        };
        FileUploadView {
            write: write.clone(),
            file: u.file.clone(),
            path: u.path.clone(),
            base_version: u.base,
            size: u.size,
            sha256: u.sha256.clone(),
            executable: u.executable,
            status: status.into(),
            pieces,
            piece_bytes,
            begun_at: u.begun_at.into(),
            abandon_at: pu::abandon_at(u.begun_at).into(),
            received: match (u.sending(), status) {
                (Sending::Pieces { .. }, UploadStatus::Begun) => u
                    .pieces
                    .iter()
                    .map(|(n, (tag, bytes))| PieceReceived {
                        number: i64::from(*n),
                        tag: tag.clone(),
                        size: bytes.len() as i64,
                    })
                    .collect(),
                _ => Vec::new(),
            },
        }
    }

    fn upload_answer(&self, write: &FileWriteId, links: bool, now: Millis) -> Answer {
        let u = &self.files.big.uploads[write];
        let mut out = ProjectFileUpload {
            upload: self.upload_view(write, now),
            links: Vec::new(),
            links_expire_at: None,
            written: None,
        };
        if links && u.status(now) == UploadStatus::Begun {
            out.links = (1..=u.sending().links())
                .map(|n| {
                    let r = pu::piece_range(u.size as u64, n).expect("a piece of the upload");
                    let (url, headers) = self.bucket_url(
                        &format!("upload/{write}/{n}"),
                        now,
                        Some((r.end - r.start) as i64),
                    );
                    PieceLink {
                        number: i64::from(n),
                        start: r.start as i64,
                        end: r.end as i64,
                        url,
                        headers,
                    }
                })
                .collect();
            out.links_expire_at = Some((now + LINK_LIFE).into());
        }
        if let Some((200, v)) = &u.answer {
            out.written = serde_json::from_value::<One<ProjectFileWritten>>(v.clone())
                .ok()
                .map(|o| o.view);
        }
        one(200, out, now)
    }

    #[allow(clippy::too_many_arguments)]
    fn upload_begin(
        &mut self,
        user: &UserId,
        machine: Option<&MachineId>,
        project: &ProjectId,
        file: &ProjectFileId,
        write: &FileWriteId,
        req: &ProjectFileUploadBegin,
        now: Millis,
    ) -> Answer {
        if let Err(r) = pf::check_path(&req.path) {
            return refusal(r);
        }
        let again = self.files.big.uploads.get(write).map(|u| UploadAgain {
            same: u.path == req.path
                && u.base == req.base_version
                && u.size == req.size
                && u.sha256 == req.sha256
                && u.executable == req.executable
                && &u.file == file,
            status: u.status(now),
        });
        let id_used_by_write = again.is_none()
            && self
                .files
                .files
                .values()
                .flat_map(|f| &f.versions)
                .any(|v| &v.write == write);
        let status = match self.files.files.get(file) {
            Some(f) if &f.project != project || !self.sees(user, f) => return not_found(),
            Some(f) if pf::path_key(&f.path) != pf::path_key(&req.path) => {
                return refusal(Refusal::with_message(
                    Code::BadInput,
                    "A file's path never changes: this id has another path. Save it as a new \
                     file.",
                ));
            }
            Some(f) => Some(pf::file_status(
                f.state,
                pf::delete_left(f.deleted_at, now),
                true,
            )),
            None => None,
        };
        let owner = (pf::visibility(&req.path) == Visibility::Personal).then(|| user.clone());
        let team = self.files.projects[project].team.clone();
        let facts = UploadBeginFacts {
            again,
            id_used_by_write,
            size: req.size,
            file: status,
            new_file: status.is_none()
                && self.live_at(project, owner.as_ref(), &req.path).is_none(),
            live_files: self
                .files
                .files
                .values()
                .filter(|f| &f.project == project && f.state == FileState::Live)
                .count(),
            team_bucket_bytes: self.team_bucket_bytes(&team, Some(now)),
        };
        match pu::upload_begin(&facts) {
            Err(r) => refusal(r),
            Ok(UploadBegin::Created) => {
                self.files.big.uploads.insert(
                    write.clone(),
                    Upload {
                        project: project.clone(),
                        file: file.clone(),
                        path: req.path.clone(),
                        base: req.base_version,
                        size: req.size,
                        sha256: req.sha256.clone(),
                        executable: req.executable,
                        facts: req.facts.clone(),
                        state: UploadState::Begun,
                        begun_at: now,
                        user: user.clone(),
                        machine: machine.cloned(),
                        pieces: BTreeMap::new(),
                        answer: None,
                    },
                );
                self.upload_answer(write, true, now)
            }
            Ok(UploadBegin::Again) => self.upload_answer(write, true, now),
            Ok(UploadBegin::Committed) => match &self.files.big.uploads[write].answer {
                Some(a) if a.0 != 200 => a.clone(),
                _ => self.upload_answer(write, false, now),
            },
        }
    }

    fn upload_abandon(&mut self, write: &FileWriteId, now: Millis) -> Answer {
        let Some(u) = self.files.big.uploads.get_mut(write) else {
            return not_found();
        };
        match pu::upload_step(u.state, UploadMove::Abandon) {
            Err(r) => refusal(r),
            Ok(state) => {
                u.state = state;
                u.pieces.clear();
                self.upload_answer(write, false, now)
            }
        }
    }

    fn upload_commit(
        &mut self,
        write: &FileWriteId,
        req: &ProjectFileUploadCommit,
        now: Millis,
    ) -> Answer {
        let Some(u) = self.files.big.uploads.get(write) else {
            return not_found();
        };
        if u.state == UploadState::Committed {
            return u.answer.clone().expect("a committed upload has its answer");
        }
        if req.pieces.iter().any(|p| p.number < 1) {
            return refusal(Refusal::with_message(
                Code::BadInput,
                "A piece's number starts at 1.",
            ));
        }
        // The object the bucket joins: the server lists the bucket's own pieces and joins them
        // when every one is there, each of its size. The sender's tags are not used.
        let joined: Option<Vec<u8>> = match u.sending() {
            Sending::OneRequest => u.pieces.get(&1).map(|(_, b)| b.clone()),
            Sending::Pieces { count } => {
                let all = (1..=count).all(|n| {
                    let r = pu::piece_range(u.size as u64, n).expect("a piece of the upload");
                    u.pieces
                        .get(&n)
                        .is_some_and(|(_, b)| b.len() as u64 == r.end - r.start)
                });
                all.then(|| {
                    u.pieces
                        .values()
                        .flat_map(|(_, b)| b.iter().copied())
                        .collect()
                })
            }
        };
        let mv = UploadMove::Commit {
            time_left: pu::upload_time_left(u.begun_at, now),
            said: u.size,
            found: joined.as_ref().map(|b| b.len() as i64),
        };
        if let Err(r) = pu::upload_step(u.state, mv) {
            if r.code == Code::BadInput {
                let u = self.files.big.uploads.get_mut(write).expect("upload");
                u.state = pu::upload_step(u.state, UploadMove::Abandon).expect("abandon");
                u.pieces.clear();
            }
            return refusal(r);
        }
        let bytes = joined.expect("a commit that moved has its object");
        let (project, file, path, base, executable, facts, user, machine, said_sha) = (
            u.project.clone(),
            u.file.clone(),
            u.path.clone(),
            u.base,
            u.executable,
            u.facts.clone(),
            u.user.clone(),
            u.machine.clone(),
            u.sha256.clone(),
        );
        // The server never checks the SHA-256 it was told; the version carries it.
        let found: Target =
            match self.write_target(&user, &project, &file, &path, &said_sha, executable, now) {
                Ok(t) => t,
                Err(a) => return a,
            };
        let outcome = match pu::upload_commit(&UploadCommitFacts {
            file: found.existing,
            path_taken_by: found.taken_head,
            same_as_head: found.same_as_head,
            base_version: base,
            live_files: found.live_files,
        }) {
            Ok(o) => o,
            Err(r) => {
                let u = self.files.big.uploads.get_mut(write).expect("upload");
                u.state = UploadState::Abandoned;
                u.pieces.clear();
                return refusal(r);
            }
        };
        let object = pu::object_name(project.as_str(), file.as_str(), write.as_str());
        let mut meta = Meta::of(&bytes);
        meta.facts = facts.filter(|f| pm::check_facts(meta.kind, &f.rules()).is_ok());
        let size = bytes.len() as i64;
        if outcome != pf::WriteOutcome::Unchanged {
            self.bucket.insert(object.clone(), bytes);
        }
        let template = Version {
            write: write.clone(),
            version: 0,
            kind: VersionKind::Write,
            base,
            sha256: Some(said_sha),
            content: None,
            executable,
            at: now,
            user,
            machine,
            size,
            object: Some(object),
            meta: Some(meta),
            purged: false,
        };
        let answer = self.apply_write(outcome, &project, file, &path, found, template, now);
        let u = self.files.big.uploads.get_mut(write).expect("upload");
        u.state = UploadState::Committed;
        u.pieces.clear();
        u.answer = Some(answer.clone());
        answer
    }

    /// The version asked for, or the newest that isn't a delete.
    fn version_of(&self, file: &ProjectFileId, version: Option<i64>) -> Option<&Version> {
        let f = self.files.files.get(file)?;
        match version {
            Some(n) => f.versions.iter().find(|v| v.version == n),
            None => f
                .versions
                .iter()
                .rev()
                .find(|v| v.kind != VersionKind::Delete),
        }
    }

    /// The checks of a version the link and the previews share: missing, a delete, purged.
    fn version_kept(&self, file: &ProjectFileId, version: Option<i64>) -> Result<&Version, Answer> {
        let Some(v) = self.version_of(file, version) else {
            return Err(not_found());
        };
        if v.kind == VersionKind::Delete {
            return Err(refusal(Refusal::with_message(
                Code::NotFound,
                "That version is a delete: it has no content.",
            )));
        }
        if v.purged {
            return Err(refusal(Refusal::with_message(
                Code::Expired,
                "This version is no longer kept.",
            )));
        }
        Ok(v)
    }

    fn link(
        &self,
        project: &ProjectId,
        file: &ProjectFileId,
        m: &api::routes::Matched<'_>,
        now: Millis,
    ) -> Answer {
        let preview = match m.query_value("preview") {
            None => None,
            Some(p) => match PreviewSize::parse(p) {
                Some(p) => Some(p),
                None => {
                    return refusal(Refusal::with_message(
                        Code::BadInput,
                        "`preview` is `large` or `small`.",
                    ));
                }
            },
        };
        let wanted = match m.query_value("version").map(str::parse::<i32>) {
            None => None,
            Some(Ok(n)) => Some(i64::from(n)),
            Some(Err(_)) => return not_found(),
        };
        let v = match self.version_kept(file, wanted) {
            Ok(v) => v,
            Err(a) => return a,
        };
        let kind = v.meta.as_ref().map_or(FileKind::Other, |m| m.kind);
        let download = m.query_value("download") == Some("true");
        let (object, size, sha, media_type) = match preview {
            Some(p) => {
                if v.meta.as_ref().map(|m| m.preview) != Some(PreviewState::Ready) {
                    return refusal(Refusal::with_message(
                        Code::WrongState,
                        "This version has no preview yet.",
                    ));
                }
                let name =
                    pu::preview_object_name(project.as_str(), file.as_str(), v.write.as_str(), p);
                match self.bucket.get(&name) {
                    Some(b) => (name, b.len() as i64, None, PREVIEW_MEDIA_TYPE.to_owned()),
                    None => {
                        return refusal(Refusal::with_message(
                            Code::WrongState,
                            "This version's preview is not there.",
                        ));
                    }
                }
            }
            None => match (&v.object, &v.meta) {
                (Some(o), Some(meta)) => {
                    (o.clone(), v.size, v.sha256.clone(), meta.media_type.clone())
                }
                _ => {
                    return refusal(Refusal::with_message(
                        Code::WrongState,
                        "This version is in the database: read it with project_file.",
                    ));
                }
            },
        };
        let serve = match preview {
            Some(_) => pm::serve(FileKind::Picture, &media_type),
            None => pm::serve(kind, &media_type),
        };
        let (url, _) = self.bucket_url(&format!("object/{object}"), now, None);
        one(
            200,
            ProjectFileLink {
                file: file.clone(),
                version: v.version,
                preview: preview.map(Into::into),
                url,
                expires_at: (now + LINK_LIFE).into(),
                size,
                sha256: sha,
                kind: kind.into(),
                media_type,
                inline: serve.inline && !download,
                content_type: serve.content_type,
            },
            now,
        )
    }

    /// The checks the previews begin and commit share: the version, then its preview state
    /// (`None` in the fake: saved before previews).
    fn previews_version(
        &self,
        file: &ProjectFileId,
        version: i64,
    ) -> Result<(&Version, &Meta), Answer> {
        let v = self.version_kept(file, Some(version))?;
        match &v.meta {
            Some(m) => Ok((v, m)),
            None => Err(refusal(Refusal::with_message(
                Code::WrongState,
                "This version was saved before previews: it gets none.",
            ))),
        }
    }

    fn previews_begin(
        &self,
        project: &ProjectId,
        file: &ProjectFileId,
        version: i64,
        req: &ProjectFilePreviewsBegin,
        now: Millis,
    ) -> Answer {
        let (v, meta) = match self.previews_version(file, version) {
            Ok(x) => x,
            Err(a) => return a,
        };
        let mut out = ProjectFilePreviews {
            version: self.version_view(v),
            links: Vec::new(),
            links_expire_at: None,
        };
        match pm::may_send_previews(meta.preview) {
            Err(r) => return refusal(r),
            Ok(false) => {}
            Ok(true) => {
                let wanted = pm::previews_for(meta.kind, &meta.media_type);
                let each_once = req.previews.len() == wanted.len()
                    && wanted
                        .iter()
                        .all(|w| req.previews.iter().filter(|p| p.size.0 == *w).count() == 1);
                if !each_once {
                    return refusal(Refusal::with_message(
                        Code::BadInput,
                        "Send one preview of each size: large and small.",
                    ));
                }
                for p in &req.previews {
                    if let Err(r) = pm::check_preview(p.size.0, p.bytes, PREVIEW_JPEG) {
                        return refusal(r);
                    }
                    let name = pu::preview_object_name(
                        project.as_str(),
                        file.as_str(),
                        v.write.as_str(),
                        p.size.0,
                    );
                    let (url, headers) =
                        self.bucket_url(&format!("object/{name}"), now, Some(p.bytes));
                    out.links.push(PreviewLink {
                        size: p.size.0.into(),
                        url,
                        headers,
                    });
                }
                out.links_expire_at = Some((now + LINK_LIFE).into());
            }
        }
        one(200, out, now)
    }

    fn previews_commit(
        &mut self,
        project: &ProjectId,
        file: &ProjectFileId,
        version: i64,
        req: &ProjectFilePreviewsCommit,
        now: Millis,
    ) -> Answer {
        let (v, meta) = match self.previews_version(file, version) {
            Ok((v, m)) => (v, m.clone()),
            Err(a) => return a,
        };
        let write = v.write.clone();
        let mut next = meta.clone();
        match req.made {
            None => {}
            Some(made) => {
                if made && meta.preview != PreviewState::Ready {
                    for size in pm::previews_for(meta.kind, &meta.media_type) {
                        let name = pu::preview_object_name(
                            project.as_str(),
                            file.as_str(),
                            write.as_str(),
                            *size,
                        );
                        // A preview that isn't there counts as 0 bytes.
                        let b = self.bucket.get(&name).map_or(&[][..], Vec::as_slice);
                        let first = &b[..b.len().min(pm::SNIFF_BYTES)];
                        if let Err(r) = pm::check_preview(*size, b.len() as i64, first) {
                            return refusal(r);
                        }
                    }
                }
                let mv = if made {
                    PreviewMove::Made
                } else {
                    PreviewMove::Failed
                };
                match pm::preview_step(meta.preview, mv) {
                    Ok(s) => next.preview = s,
                    Err(r) => return refusal(r),
                }
            }
        }
        // Facts are kept only for a version that has none; facts that fail the check are
        // dropped, never refused.
        if let Some(f) = &req.facts
            && meta.facts.is_none()
            && pm::check_facts(meta.kind, &f.rules()).is_ok()
        {
            next.facts = Some(f.clone());
        }
        let f = self.files.files.get_mut(file).expect("file");
        let v = f
            .versions
            .iter_mut()
            .find(|v| v.version == version)
            .expect("version");
        v.meta = Some(next);
        let v = v.clone();
        one(200, self.version_view(&v), now)
    }
}

/// The answer to a big-file route, or `None` for any other route. The project is the team's
/// and active (checked before).
/// The first bytes of a JPEG picture: what a preview's begin checks its size with.
const PREVIEW_JPEG: &[u8] = &[0xFF, 0xD8, 0xFF];

pub(super) fn route(
    w: &mut World,
    caller: &Caller,
    project: &ProjectId,
    file: &ProjectFileId,
    m: &api::routes::Matched<'_>,
    body: &[u8],
    now: Millis,
) -> Option<Answer> {
    let name = m.route.name;
    if !matches!(
        name,
        "project_file_upload"
            | "project_file_upload_read"
            | "project_file_upload_commit"
            | "project_file_upload_abandon"
            | "project_file_link"
            | "project_file_previews"
            | "project_file_previews_commit"
    ) {
        return None;
    }
    if !w.files.big.on {
        return Some(not_found());
    }
    macro_rules! parse {
        () => {
            match super::parse(body) {
                Ok(v) => v,
                Err(a) => return Some(a),
            }
        };
    }
    let write = FileWriteId::new(m.param("write").unwrap_or(""));
    let mine = |w: &World| {
        w.files
            .big
            .uploads
            .get(&write)
            .is_some_and(|u| &u.project == project && &u.file == file && u.user == caller.user)
    };
    let readable = |w: &World| {
        w.files
            .files
            .get(file)
            .is_some_and(|f| &f.project == project && w.reaches(caller, f))
    };
    // An upload and previews need the right to write the file: a cloud key that reaches it
    // only through a shortcut reads it.
    let writable = |w: &World| {
        w.files.files.get(file).is_none_or(|f| {
            caller.scope.as_ref().is_none_or(|s| {
                rules::project::agent_reach(s, f.project.as_str(), &f.path)
                    == rules::project::Reach::Write
            })
        })
    };
    let read_only = || {
        Some(refusal(Refusal::with_message(
            Code::NotAllowed,
            "A shortcut is read only. Write in this repository's project.",
        )))
    };
    let version: Option<i64> = m.param("version").and_then(|v| v.parse().ok());
    Some(match name {
        "project_file_upload" | "project_file_previews" | "project_file_previews_commit"
            if readable(w) && !writable(w) =>
        {
            return read_only();
        }
        "project_file_upload" => {
            let req: ProjectFileUploadBegin = parse!();
            w.upload_begin(
                &caller.user,
                Some(&caller.machine),
                project,
                file,
                &write,
                &req,
                now,
            )
        }
        "project_file_upload_read" if mine(w) => w.upload_answer(&write, false, now),
        "project_file_upload_commit" if mine(w) => {
            let req: ProjectFileUploadCommit = parse!();
            w.upload_commit(&write, &req, now)
        }
        "project_file_upload_abandon" if mine(w) => w.upload_abandon(&write, now),
        "project_file_link" if readable(w) => w.link(project, file, m, now),
        "project_file_previews" if readable(w) => {
            let req: ProjectFilePreviewsBegin = parse!();
            w.previews_begin(project, file, version.unwrap_or(0), &req, now)
        }
        "project_file_previews_commit" if readable(w) => {
            let req: ProjectFilePreviewsCommit = parse!();
            w.previews_commit(project, file, version.unwrap_or(0), &req, now)
        }
        _ => not_found(),
    })
}

type Served = Response<Either<Full<Bytes>, FeedBody>>;

fn answer(status: u16, body: Vec<u8>, headers: &[(&str, String)]) -> Served {
    let mut r = Response::builder()
        .status(status)
        .header("content-type", "application/octet-stream");
    for (k, v) in headers {
        r = r.header(*k, v);
    }
    r.body(Either::Left(Full::new(Bytes::from(body))))
        .expect("response")
}

/// `bytes=a-b` or `bytes=a-` of a body of `len` bytes: `a..b+1`.
fn range_of(header: &str, len: usize) -> Option<std::ops::Range<usize>> {
    let spec = header.strip_prefix("bytes=")?;
    let (a, b) = spec.split_once('-')?;
    let start: usize = a.parse().ok()?;
    let end = if b.is_empty() {
        len
    } else {
        b.parse::<usize>().ok()?.saturating_add(1).min(len)
    };
    (start < end || (start == 0 && len == 0)).then_some(start..end)
}

/// Serves a request to `/files-bucket/…`.
pub(super) async fn serve_bucket(
    req: Request<Incoming>,
    world: &Mutex<World>,
    clock: &FakeClock,
) -> Result<Served, std::io::Error> {
    let method = req.method().as_str().to_owned();
    let uri = req.uri().clone();
    let path = uri
        .path()
        .strip_prefix("/files-bucket/")
        .unwrap_or_default()
        .to_owned();
    let query = |k: &str| -> Option<i64> {
        uri.query().and_then(|q| {
            q.split('&')
                .find_map(|kv| kv.strip_prefix(k)?.strip_prefix('='))
                .and_then(|v| v.parse().ok())
        })
    };
    let expires = query("expires");
    let length = query("length");
    let header = |n: &str| {
        req.headers()
            .get(n)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    };
    // A `PUT` link signs its `Content-Length`, as S3 signs `content-length;host`: a body of
    // another length is refused. A `GET` link carries everything in its URL.
    let said_length: Option<i64> = header("content-length").and_then(|v| v.parse().ok());
    let range = header("range");
    let body = req
        .into_body()
        .collect()
        .await
        .map(|b| b.to_bytes().to_vec())
        .unwrap_or_default();
    let signed = method != "PUT"
        || (length.is_some() && said_length == length && length == Some(body.len() as i64));
    let now = clock.now();
    let mut w = world.lock().expect("world lock");
    let mut log = BucketRequest {
        method: method.clone(),
        path: path.clone(),
        range: range.clone(),
        bytes: body.len(),
        status: 0,
    };
    let refused = if !signed {
        Some((403, "The signature doesn't match."))
    } else if expires.is_none_or(|e| now > Millis(e)) {
        Some((403, "Request has expired."))
    } else {
        None
    };
    if let Some((status, why)) = refused {
        log.status = status;
        w.files.big.log.push(log);
        return Ok(answer(status, why.as_bytes().to_vec(), &[]));
    }
    let cut = w.files.big.cut;
    match (method.as_str(), path.split_once('/')) {
        ("PUT", Some(_)) if matches!(cut, Some(Cut::Expire)) => {
            w.files.big.cut = None;
            log.status = 403;
            w.files.big.log.push(log);
            Ok(answer(403, b"Request has expired.".to_vec(), &[]))
        }
        ("PUT", Some((what, rest))) => {
            if let Some(f) = w.files.big.on_put.take() {
                f();
            }
            if matches!(cut, Some(Cut::Put)) {
                w.files.big.cut = None;
                log.status = 0;
                w.files.big.log.push(log);
                return Err(std::io::Error::other("connection cut"));
            }
            let tag = format!("\"{}\"", &sha_hex(&body)[..32]);
            let status = match what {
                "upload" => {
                    let (write, n) = rest.split_once('/').unwrap_or((rest, ""));
                    let n: u32 = n.parse().unwrap_or(0);
                    let write = FileWriteId::new(write);
                    match w.files.big.uploads.get_mut(&write) {
                        Some(u)
                            if u.state == UploadState::Begun
                                && pu::piece_range(u.size as u64, n).is_some() =>
                        {
                            u.pieces.insert(n, (tag.clone(), body));
                            200
                        }
                        _ => 404,
                    }
                }
                "object" => {
                    w.bucket.insert(rest.to_owned(), body);
                    200
                }
                _ => 404,
            };
            log.status = status;
            w.files.big.log.push(log);
            Ok(answer(status, Vec::new(), &[("etag", tag)]))
        }
        ("GET", Some(("object", name))) => {
            let Some(all) = w.bucket.get(name).cloned() else {
                log.status = 404;
                w.files.big.log.push(log);
                return Ok(answer(404, b"NoSuchKey".to_vec(), &[]));
            };
            let (status, part, mut headers) = match range.as_deref() {
                None => (200, all.clone(), Vec::new()),
                Some(r) => match range_of(r, all.len()) {
                    Some(rg) => (
                        206,
                        all[rg.clone()].to_vec(),
                        vec![(
                            "content-range",
                            format!("bytes {}-{}/{}", rg.start, rg.end.max(1) - 1, all.len()),
                        )],
                    ),
                    None => {
                        log.status = 416;
                        w.files.big.log.push(log);
                        return Ok(answer(416, Vec::new(), &[]));
                    }
                },
            };
            log.status = status;
            log.bytes = part.len();
            if let Some(Cut::Get { after }) = cut {
                w.files.big.cut = None;
                log.bytes = after.min(part.len());
                w.files.big.log.push(log);
                headers.push(("content-length", part.len().to_string()));
                let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
                let _ = tx.send(Bytes::from(part[..after.min(part.len())].to_vec()));
                drop(tx);
                let mut r = Response::builder().status(status);
                for (k, v) in &headers {
                    r = r.header(*k, v);
                }
                return Ok(r.body(Either::Right(FeedBody::of(rx))).expect("response"));
            }
            if let Some((chunk, every)) = w.files.big.pace {
                w.files.big.log.push(log);
                headers.push(("content-length", part.len().to_string()));
                let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
                tokio::spawn(async move {
                    for piece in part.chunks(chunk.max(1)) {
                        if tx.send(Bytes::from(piece.to_vec())).is_err() {
                            return;
                        }
                        tokio::time::sleep(every).await;
                    }
                });
                let mut r = Response::builder().status(status);
                for (k, v) in &headers {
                    r = r.header(*k, v);
                }
                return Ok(r.body(Either::Right(FeedBody::of(rx))).expect("response"));
            }
            w.files.big.log.push(log);
            Ok(answer(status, part, &headers))
        }
        _ => {
            log.status = 405;
            w.files.big.log.push(log);
            Ok(answer(405, Vec::new(), &[]))
        }
    }
}

impl FakeServer {
    /// `true`: the server has a bucket from now on: files over 1 MiB go there by uploads, and
    /// every view carries `stored` and the project's `bucket`. `false` (the default): an older
    /// server, or one without a bucket.
    pub fn use_bucket(&self, on: bool) {
        self.with(|w| w.files.big.on = on);
    }

    /// Counts `bytes` more as in a team's bucket: what fills it to `quota_full`.
    pub fn fill_team_bucket(&self, team: &TeamId, bytes: i64) {
        self.with(|w| {
            w.files.big.filled.insert(team.clone(), bytes);
        })
    }

    /// The next `PUT` to the bucket closes the connection without an answer and keeps nothing.
    pub fn cut_next_bucket_put(&self) {
        self.with(|w| w.files.big.cut = Some(Cut::Put));
    }

    /// The next `GET` from the bucket sends `after` bytes, then closes the connection.
    pub fn cut_next_bucket_get(&self, after: usize) {
        self.with(|w| w.files.big.cut = Some(Cut::Get { after }));
    }

    /// Every `GET` of an object from now on sends `chunk` bytes, then waits `every`, and so
    /// on: a slow link.
    pub fn pace_bucket_gets(&self, chunk: usize, every: std::time::Duration) {
        self.with(|w| w.files.big.pace = Some((chunk, every)));
    }

    /// Runs `f` when the next `PUT` to the bucket has arrived, before it is answered: what a
    /// sender sees as a change while its bytes were going.
    pub fn on_next_bucket_put(&self, f: impl FnOnce() + Send + 'static) {
        self.with(|w| w.files.big.on_put = Some(Box::new(f)));
    }

    /// The next `PUT` to the bucket is answered 403, as when its link ran out.
    pub fn expire_next_bucket_put(&self) {
        self.with(|w| w.files.big.cut = Some(Cut::Expire));
    }

    /// Changes one byte of a file's newest version in the bucket: what a reader must find by
    /// its SHA-256.
    pub fn damage_file_bytes(&self, file: &ProjectFileId) {
        self.with(|w| {
            let o = w.files.files[file]
                .versions
                .last()
                .and_then(|v| v.object.clone());
            if let Some(b) = o.and_then(|o| w.bucket.get_mut(&o)) {
                b[0] ^= 0xff;
            }
        })
    }

    /// Every request to the bucket so far, in order.
    pub fn bucket_requests(&self) -> Vec<BucketRequest> {
        self.with(|w| w.files.big.log.clone())
    }

    /// Every upload, oldest first.
    pub fn uploads(&self) -> Vec<ServerUpload> {
        self.with(|w| {
            let mut out: Vec<(Millis, ServerUpload)> = w
                .files
                .big
                .uploads
                .iter()
                .map(|(write, u)| {
                    (
                        u.begun_at,
                        ServerUpload {
                            write: write.clone(),
                            file: u.file.clone(),
                            path: u.path.clone(),
                            size: u.size,
                            state: u.state,
                            pieces: u.pieces.keys().copied().collect(),
                        },
                    )
                })
                .collect();
            out.sort_by(|a, b| {
                a.0.cmp(&b.0)
                    .then(a.1.write.as_str().cmp(b.1.write.as_str()))
            });
            out.into_iter().map(|(_, u)| u).collect()
        })
    }

    /// A teammate's save of a file over 1 MiB, as their machine sends it: a begin, every piece,
    /// a commit. `base` is the version they saw (0: new). Returns the commit's status and
    /// answer (or the refusal that stopped it).
    pub fn save_big_file(
        &self,
        person: &super::TestPerson,
        project: &ProjectId,
        path: &str,
        bytes: &[u8],
        base: i64,
    ) -> Answer {
        let now = self.clock.now();
        self.with(|w| {
            let on = w.files.big.on;
            w.files.big.on = true;
            let owner = (pf::visibility(path) == Visibility::Personal).then(|| person.id.clone());
            let file = w
                .live_at(project, owner.as_ref(), path)
                .or_else(|| {
                    w.files
                        .files
                        .iter()
                        .find(|(_, f)| &f.project == project && f.path == path)
                        .map(|(id, _)| id.clone())
                })
                .unwrap_or_else(|| ProjectFileId::new(super::new_id()));
            let write = FileWriteId::new(super::new_id());
            let req = ProjectFileUploadBegin {
                path: path.to_owned(),
                base_version: base,
                size: bytes.len() as i64,
                sha256: sha_hex(bytes),
                executable: false,
                session: None,
                facts: None,
            };
            let a = w.upload_begin(&person.id, None, project, &file, &write, &req, now);
            if a.0 != 200 {
                w.files.big.on = on;
                return a;
            }
            let mut tags = Vec::new();
            let u = w.files.big.uploads.get_mut(&write).expect("upload");
            for n in 1..=u.sending().links() {
                let r = pu::piece_range(bytes.len() as u64, n).expect("piece");
                let piece = bytes[r.start as usize..r.end as usize].to_vec();
                let tag = format!("\"{}\"", &sha_hex(&piece)[..32]);
                u.pieces.insert(n, (tag.clone(), piece));
                tags.push(PieceTag {
                    number: i64::from(n),
                    tag,
                });
            }
            let pieces = match u.sending() {
                Sending::OneRequest => Vec::new(),
                Sending::Pieces { .. } => tags,
            };
            let a = w.upload_commit(&write, &ProjectFileUploadCommit { pieces }, now);
            w.files.big.on = on;
            a
        })
    }

    /// The bytes of a file's newest version, wherever the server keeps them.
    pub fn file_bytes(&self, file: &ProjectFileId) -> Option<Vec<u8>> {
        self.with(|w| {
            let v = w.files.files.get(file)?.versions.last()?;
            v.content
                .clone()
                .or_else(|| v.object.as_ref().and_then(|o| w.bucket.get(o).cloned()))
        })
    }

    /// What the server read and was told about a file's newest version: its kind, media type,
    /// facts and preview state.
    pub fn file_meta(
        &self,
        file: &ProjectFileId,
    ) -> Option<(FileKind, String, Option<FileFacts>, PreviewState)> {
        self.with(|w| {
            let m = w.files.files.get(file)?.versions.last()?.meta.clone()?;
            Some((m.kind, m.media_type, m.facts, m.preview))
        })
    }

    /// A preview of a file's newest version, if one reached the bucket.
    pub fn file_preview(&self, file: &ProjectFileId, size: PreviewSize) -> Option<Vec<u8>> {
        self.with(|w| {
            let f = w.files.files.get(file)?;
            let v = f.versions.last()?;
            let name =
                pu::preview_object_name(f.project.as_str(), file.as_str(), v.write.as_str(), size);
            w.bucket.get(&name).cloned()
        })
    }

    /// Puts both previews of a file's newest version in the bucket and marks them ready, as
    /// another machine would have.
    pub fn set_file_previews(&self, file: &ProjectFileId, large: &[u8], small: &[u8]) {
        self.with(|w| {
            let f = w.files.files.get_mut(file).expect("file");
            let project = f.project.clone();
            let v = f.versions.last_mut().expect("version");
            if let Some(m) = &mut v.meta {
                m.preview = PreviewState::Ready;
            }
            let write = v.write.clone();
            for (size, b) in [(PreviewSize::Large, large), (PreviewSize::Small, small)] {
                let name =
                    pu::preview_object_name(project.as_str(), file.as_str(), write.as_str(), size);
                w.bucket.insert(name, b.to_vec());
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::range_of;

    #[test]
    fn ranges_are_read_as_a_bucket_reads_them() {
        assert_eq!(range_of("bytes=0-9", 100), Some(0..10));
        assert_eq!(range_of("bytes=90-", 100), Some(90..100));
        assert_eq!(range_of("bytes=90-200", 100), Some(90..100));
        assert_eq!(range_of("bytes=100-", 100), None);
        assert_eq!(range_of("items=0-1", 100), None);
    }
}
