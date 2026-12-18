//! Sending a big project file (over `rules::project_file::MAX_FILE_BYTES`) straight to the
//! team's file storage: begin an upload on the team server, send each piece by its link, a few
//! at a time, then commit. The upload's id is the write's id, kept in the store with the write,
//! so a pass after a break or a restart asks the server which pieces arrived and sends only the
//! others.
//!
//! A big file's bytes are never copied: the file in the folder is what is sent, read in chunks
//! while it goes. The row says which bytes those are (their SHA-256, size and time, from the
//! scan): before each piece and after it, the file must still have that size and time. If it
//! changed or went away, the upload is abandoned and the write dropped; the scan records the
//! file as it is now, and it is sent again with a new write id.

use super::bucket::{self, BucketError};
use super::push::{self, Sent, Wait};
use super::sync::disk_path;
use super::{FilesError, previews};
use crate::net::{Reply, Server};
use api::project::ProjectFileWritten;
use api::project_media::{
    FileFacts, PieceLink, PieceTag, ProjectFileUpload, ProjectFileUploadBegin,
    ProjectFileUploadCommit,
};
use api::requests::One;
use api::{ErrorBody, SessionId};
use rules::project_presence::TransferDirection;
use rules::project_upload::{self as pu, Sending, TEAM_BUCKET_FULL, UPLOAD_ABANDONED};
use rules::{Code, Millis};
use std::collections::BTreeMap;
use std::path::Path;
use store::{PendingWrite, Store, TransferStart};

/// How many pieces go at once. Three keeps a home line busy without one slow piece holding up
/// the others, and caps what is read from disk and in flight at three chunks' queues. The
/// bucket takes pieces in any order.
pub const PIECES_AT_ONCE: usize = 3;

/// How a big file's send ended in this pass.
// One per file sent; boxing would only add noise, as for `Sent`.
#[allow(clippy::large_enum_variant)]
#[derive(Debug)]
pub(super) enum BigSent {
    /// The server answered the commit (or the begin, for an upload committed before): settle it
    /// as a write.
    Sent(Sent),
    /// The file changed or went away, or the server let the upload go: the write is dropped,
    /// and the file goes again with a new id.
    Dropped,
    /// Not all of it went (a piece is missing, a link was refused twice): the next pass goes on
    /// from what the bucket has.
    Later,
}

/// What the server or the bucket said, sorted for one file's upload.
fn sent_of<T>(reply: Reply<T>) -> Sent {
    push::sort_write(match reply {
        Reply::Done { status, .. } => {
            Reply::NoAnswer(format!("an answer of {status} to a refused call"))
        }
        Reply::Refused { status, body } => Reply::Refused { status, body },
        Reply::SignedOut => Reply::SignedOut,
        Reply::NotMember(b) => Reply::NotMember(b),
        Reply::UpdateRequired(b) => Reply::UpdateRequired(b),
        Reply::NoAnswer(w) => Reply::NoAnswer(w),
    })
}

/// A refusal that means this upload can't go on, and the file goes again with a new id: it ran
/// out, was abandoned, or its id was taken. (`id_reused` after a restart that lost nothing is
/// not expected: the id is the write's.)
fn upload_gone(body: &ErrorBody) -> bool {
    match body.error.code.known() {
        Some(Code::Expired | Code::IdReused) => true,
        Some(Code::WrongState) => body.error.message == UPLOAD_ABANDONED,
        _ => false,
    }
}

/// A refusal of the team's bucket for room: this file waits, sending goes on for the others,
/// and it is tried again hourly. Too many files in the project is the project's stop, as for a
/// write.
fn bucket_full(body: &ErrorBody) -> bool {
    body.error.code.known() == Some(Code::QuotaFull) && body.error.message == TEAM_BUCKET_FULL
}

/// The ids and paths of one upload.
pub(super) struct Upload<'a> {
    pub server: &'a Server,
    pub team: &'a str,
    pub project: &'a str,
    pub folder: &'a Path,
    pub write: &'a PendingWrite,
    pub session: Option<&'a str>,
    /// How long it may go on now: the pieces not sent by then go in a later pass.
    pub moving: super::presence::Moving,
}

impl Upload<'_> {
    fn params(&self) -> [&str; 4] {
        [
            self.team,
            self.project,
            &self.write.file_id,
            &self.write.write_id,
        ]
    }

    /// Lets the upload go on the server, then drops the write. Any answer of the server will do
    /// (an upload that never began, or ran out, is refused). With no answer the write stays: the
    /// next pass finds the file changed again and asks again, so the pieces don't wait out
    /// the upload's day in the team's bucket.
    async fn abandon(&self, store: &mut Store) -> Result<BigSent, FilesError> {
        let reply: Reply<One<ProjectFileUpload>> = self
            .server
            .route::<(), _>("project_file_upload_abandon", &self.params(), None, None)
            .await;
        match reply {
            Reply::Done { .. } | Reply::Refused { .. } => {
                store.drop_write(&self.write.write_id)?;
                Ok(BigSent::Dropped)
            }
            other => Ok(BigSent::Sent(sent_of(other))),
        }
    }

    async fn begin(&self, body: &ProjectFileUploadBegin) -> Reply<One<ProjectFileUpload>> {
        self.server
            .route("project_file_upload", &self.params(), None, Some(body))
            .await
    }

    /// Sends the file. Every answer is the caller's to settle; the store's transfer row shows
    /// how far it is meanwhile.
    pub(super) async fn send(&self, store: &mut Store, now: Millis) -> Result<BigSent, FilesError> {
        let w = self.write;
        let (Some(sha), Some(size)) = (w.sha256.clone(), w.size) else {
            return Err(FilesError::Refused(rules::Refusal::with_message(
                Code::Internal,
                "Only a big file's write is an upload.",
            )));
        };
        let at = disk_path(self.folder, &w.path);
        let row = store.file(&w.file_id)?;
        let mtime = row.disk_mtime_ns.unwrap_or_default();
        // The bytes to send are the file on disk; the row says what they are. A change the
        // scan recorded since the write was claimed shows as another SHA-256 (or size) here; one
        // while a piece goes, by the time after it (`bucket::put_range`). The time checked here
        // and before each piece only spares a begin, or bytes, for a file changed already.
        let whole = row.on_disk
            && row.disk_sha256.as_deref() == Some(sha.as_str())
            && row.disk_size == Some(size)
            && bucket::still(&at, size, mtime);
        if !whole {
            return self.abandon(store).await;
        }
        let begin = ProjectFileUploadBegin {
            path: w.path.clone(),
            base_version: w.base_version,
            size,
            sha256: sha.clone(),
            executable: w.executable,
            session: self.session.map(SessionId::new),
            facts: local_facts(&at).await,
        };
        let mut rounds = 0;
        loop {
            rounds += 1;
            let up = match self.begin(&begin).await {
                Reply::Done { answer, .. } => answer.view,
                Reply::Refused { body, .. } if upload_gone(&body) => {
                    store.drop_write(&w.write_id)?;
                    return Ok(BigSent::Dropped);
                }
                Reply::Refused { body, .. } if bucket_full(&body) => {
                    return Ok(BigSent::Sent(Sent::Refused(body)));
                }
                other => return Ok(BigSent::Sent(sent_of(other))),
            };
            if let Some(written) = up.written {
                store.transfer_ended(&w.file_id)?;
                return Ok(BigSent::Sent(Sent::Stored(written.file)));
            }
            let mut tags: BTreeMap<i64, String> = up
                .upload
                .received
                .iter()
                .map(|p| (p.number, p.tag.clone()))
                .collect();
            let done: i64 = up.upload.received.iter().map(|p| p.size).sum();
            store.transfer_started(
                &TransferStart {
                    file: &w.file_id,
                    direction: TransferDirection::Sending,
                    version: 0,
                    sha256: &sha,
                    total: size,
                    done,
                },
                now,
            )?;
            let todo: Vec<PieceLink> = up
                .links
                .into_iter()
                .filter(|l| !tags.contains_key(&l.number))
                .collect();
            match self
                .pieces(store, &at, (size, mtime), done, todo, &mut tags)
                .await?
            {
                Pieces::Sent => {}
                Pieces::FileChanged => return self.abandon(store).await,
                Pieces::LinkRefused if rounds < 3 => continue,
                Pieces::LinkRefused => return Ok(BigSent::Later),
                Pieces::Late => return Ok(BigSent::Later),
                Pieces::NoAnswer(why) => {
                    return Ok(BigSent::Sent(Sent::Wait(Wait::NoAnswer(why))));
                }
            }
            let pieces = match pu::sending(size as u64) {
                Some(Sending::Pieces { .. }) => tags
                    .into_iter()
                    .map(|(number, tag)| PieceTag { number, tag })
                    .collect(),
                _ => Vec::new(),
            };
            let reply: Reply<One<ProjectFileWritten>> = self
                .server
                .route(
                    "project_file_upload_commit",
                    &self.params(),
                    None,
                    Some(&ProjectFileUploadCommit { pieces }),
                )
                .await;
            return Ok(match reply {
                Reply::Done { answer, .. } => {
                    store.transfer_ended(&w.file_id)?;
                    BigSent::Sent(Sent::Stored(answer.view.file))
                }
                Reply::Refused { body, .. } if upload_gone(&body) => {
                    store.drop_write(&w.write_id)?;
                    BigSent::Dropped
                }
                // Another size reached the bucket than the file has: the server let it go.
                Reply::Refused { body, .. } if body.error.code.known() == Some(Code::BadInput) => {
                    store.drop_write(&w.write_id)?;
                    BigSent::Dropped
                }
                // A piece is missing: the next pass asks what arrived and sends the rest.
                Reply::Refused { body, .. }
                    if body.error.code.known() == Some(Code::WrongState) =>
                {
                    BigSent::Later
                }
                Reply::Refused { body, .. } if bucket_full(&body) => {
                    BigSent::Sent(Sent::Refused(body))
                }
                other => {
                    let sent = push::sort_write(other);
                    if !matches!(sent, Sent::Wait(_)) {
                        store.transfer_ended(&w.file_id)?;
                    }
                    BigSent::Sent(sent)
                }
            });
        }
    }

    /// Sends the pieces not in the bucket yet, [`PIECES_AT_ONCE`] at a time, keeping each tag.
    async fn pieces(
        &self,
        store: &mut Store,
        at: &Path,
        stat: (i64, i64),
        mut done: i64,
        todo: Vec<PieceLink>,
        tags: &mut BTreeMap<i64, String>,
    ) -> Result<Pieces, FilesError> {
        let mut todo = todo.into_iter();
        let mut running = tokio::task::JoinSet::new();
        let mut end = Pieces::Sent;
        let until = tokio::time::Instant::from_std(self.moving.until);
        let total = self.write.size.unwrap_or_default();
        loop {
            // No piece starts after the time given; one going then stops, and is sent again.
            if matches!(end, Pieces::Sent) && tokio::time::Instant::now() >= until {
                end = Pieces::Late;
            }
            while matches!(end, Pieces::Sent) && running.len() < PIECES_AT_ONCE {
                let Some(link) = todo.next() else {
                    break;
                };
                let (server, path) = (self.server.clone(), at.to_owned());
                running.spawn(async move {
                    let range = link.start.max(0) as u64..link.end.max(0) as u64;
                    let len = link.end - link.start;
                    let put =
                        bucket::put_range(&server, &link.url, &link.headers, &path, range, stat);
                    let tag = tokio::time::timeout_at(until, put)
                        .await
                        .unwrap_or(Err(BucketError::Late));
                    (link.number, len, tag)
                });
            }
            let Some(joined) = running.join_next().await else {
                return Ok(end);
            };
            let (number, len, tag) = joined.map_err(|e| {
                FilesError::Io(std::io::Error::other(format!("a piece's task failed: {e}")))
            })?;
            match tag {
                Ok(tag) => {
                    tags.insert(number, tag);
                    done += len;
                    store.transfer_progress(&self.write.file_id, done)?;
                    if let Some(tell) = self.moving.progress {
                        tell(&self.write.path, done, total);
                    }
                }
                // The first reason to stop is kept; the pieces already going finish.
                Err(e) if matches!(end, Pieces::Sent) => {
                    end = match e {
                        BucketError::FileChanged => Pieces::FileChanged,
                        BucketError::LinkRefused | BucketError::Answered(_) => Pieces::LinkRefused,
                        BucketError::NoAnswer(why) | BucketError::Io(why) => Pieces::NoAnswer(why),
                        BucketError::Stopped => Pieces::NoAnswer("stopped".into()),
                        BucketError::Late => Pieces::Late,
                    };
                }
                Err(_) => {}
            }
        }
    }
}

enum Pieces {
    Sent,
    /// The time given ran out: the rest goes in a later pass.
    Late,
    FileChanged,
    LinkRefused,
    NoAnswer(String),
}

/// What this machine reads from a big file before sending it: a picture's size in pixels, from
/// its header. Nothing for other kinds (a video's length or a PDF's pages would need a reader
/// this build doesn't have).
async fn local_facts(at: &Path) -> Option<FileFacts> {
    let at = at.to_owned();
    tokio::task::spawn_blocking(move || previews::picture_size(&at))
        .await
        .ok()
        .flatten()
        .map(|(w, h)| FileFacts {
            width: Some(i64::from(w)),
            height: Some(i64::from(h)),
            duration_ms: None,
            pages: None,
        })
}
