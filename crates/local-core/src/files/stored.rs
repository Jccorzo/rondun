//! What a project file is and where its bytes are, as the socket's views and the agent tools
//! show it: its kind and media type (the server's word for the team's newest version, or read
//! from the first bytes of what is on this machine), its facts, its previews, and for a file in
//! the file storage, whether it is in the folder.

use super::blobs::Blobs;
use super::previews;
use api::project_media::{
    EntryStored, FileFacts, LocalStoredView, LocalTransferView, PresenceActionView,
};
use rules::project_file::{self as pf, Place};
use rules::project_media::{self as pm, FileKind, PreviewSize, PreviewState};
use rules::project_presence::{Presence, presence_actions};
use std::io::Read;
use std::path::Path;
use store::{FileRow, TransferRow};

/// What a file is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct What {
    pub kind: FileKind,
    pub media_type: String,
    pub facts: Option<FileFacts>,
}

/// Whether the team's newest version is what this machine has (or would have: a file not in
/// the folder is the team's newest).
pub fn is_head(f: &FileRow) -> bool {
    f.head_version > 0
        && !f.head_deleted
        && (!f.on_disk || f.disk_sha256.is_some() && f.disk_sha256 == f.head_sha256)
}

/// The first bytes of the file at `path`, as many as [`pm::sniff`] reads.
pub fn first_bytes(path: &Path) -> Option<Vec<u8>> {
    let file = std::fs::File::open(platform::long_path(path)).ok()?;
    let mut first = Vec::with_capacity(pm::SNIFF_BYTES);
    file.take(pm::SNIFF_BYTES as u64)
        .read_to_end(&mut first)
        .ok()?;
    Some(first)
}

/// What the bytes at `path` are, read from their first bytes, with a picture's size in pixels
/// read from its header.
pub fn what_at(path: &Path) -> Option<What> {
    let first = first_bytes(path)?;
    let sniffed = pm::sniff(&first);
    let facts = (sniffed.kind == FileKind::Picture)
        .then(|| previews::picture_size(path))
        .flatten()
        .map(|(w, h)| FileFacts {
            width: Some(i64::from(w)),
            height: Some(i64::from(h)),
            duration_ms: None,
            pages: None,
        });
    Some(What {
        kind: sniffed.kind,
        media_type: sniffed.media_type.to_owned(),
        facts,
    })
}

/// What the server says the team's newest version is, when that is this machine's file.
pub fn what_of_head(f: &FileRow) -> Option<What> {
    let kind = f.head_kind.filter(|_| is_head(f))?;
    Some(What {
        kind,
        media_type: f
            .head_media_type
            .clone()
            .unwrap_or_else(|| pm::UNKNOWN_MEDIA_TYPE.to_owned()),
        facts: f.head_facts.clone(),
    })
}

/// What a file is: the server's word when this machine has the team's newest version, else read
/// from `disk` (the file in the folder) or, for a file up to 1 MiB, from its blob. `None`: not
/// known here (a big file never sent and not passed its path).
pub fn what(blobs: &Blobs, disk: Option<&Path>, f: &FileRow) -> Option<What> {
    if let Some(w) = what_of_head(f) {
        return Some(w);
    }
    if let Some(at) = disk.filter(|_| f.on_disk)
        && let Some(w) = what_at(at)
    {
        return Some(w);
    }
    let sha = f.disk_sha256.as_deref()?;
    if f.disk_size.unwrap_or(0) > pf::MAX_FILE_BYTES as i64 {
        return None;
    }
    what_at(&blobs.path(sha).ok()?)
}

/// Where the file's bytes are: where the team's newest version is, or for a file not sent yet,
/// where its size puts it.
pub fn place(f: &FileRow) -> Option<Place> {
    if f.on_disk
        && !is_head(f)
        && let Some(size) = f.disk_size
    {
        return Some(pf::place_for(size.max(0) as u64));
    }
    f.head_place
        .or_else(|| f.disk_size.map(|s| pf::place_for(s.max(0) as u64)))
}

/// The size of what the file is: the one on disk, or the team's newest for a file not here.
pub fn size(f: &FileRow) -> i64 {
    if f.on_disk {
        f.disk_size.unwrap_or(0)
    } else {
        f.head_size.unwrap_or(0)
    }
}

/// A cached preview of the team's newest version, large first, as a full path.
pub fn preview_path(blobs: &Blobs, f: &FileRow) -> Option<String> {
    let sha = f.head_sha256.as_deref().filter(|_| is_head(f))?;
    let dir = previews::cache_dir_beside(blobs);
    [PreviewSize::Large, PreviewSize::Small]
        .into_iter()
        .map(|s| previews::cache_path_in(&dir, sha, s))
        .find(|p| p.is_file())
        .map(|p| p.to_string_lossy().into_owned())
}

/// The presence of a file in the bucket; `None` for one in the database.
pub fn presence(f: &FileRow) -> Option<Presence> {
    if place(f) != Some(Place::Bucket) {
        return None;
    }
    f.presence.or(f.on_disk.then_some(Presence::Here))
}

/// The view of a transfer.
pub fn transfer_view(t: &TransferRow) -> LocalTransferView {
    LocalTransferView {
        project: api::ProjectId::new(&t.project_id),
        file: api::ProjectFileId::new(&t.file_id),
        path: t.path.clone(),
        direction: t.direction.into(),
        done_bytes: t.done_bytes,
        total_bytes: t.total_bytes,
        started_at: api::Time(t.started_at.0),
    }
}

/// What the socket shows of a file's kind and bytes. `transfer`: its bytes going now.
pub fn local_view(
    blobs: &Blobs,
    f: &FileRow,
    transfer: Option<&TransferRow>,
) -> Option<LocalStoredView> {
    let place = place(f)?;
    let what = what(blobs, None, f);
    let preview = match (&what, is_head(f)) {
        (_, true) if f.head_preview.is_some() => f.head_preview,
        (Some(w), _) => Some(pm::first_preview_state(w.kind, &w.media_type)),
        (None, _) => None,
    };
    let presence = presence(f);
    let actions: Vec<PresenceActionView> = presence
        .map(|p| {
            presence_actions(p, f.unsent())
                .into_iter()
                .map(Into::into)
                .collect()
        })
        .unwrap_or_default();
    Some(LocalStoredView {
        place: place.into(),
        kind: what.as_ref().map(|w| w.kind.into()),
        media_type: what.as_ref().map(|w| w.media_type.clone()),
        facts: what.and_then(|w| w.facts),
        preview: preview.map(Into::into),
        preview_path: preview_path(blobs, f),
        presence: presence.map(Into::into),
        actions,
        transfer: transfer.map(transfer_view),
        fetch_failed: fetch_failed(f),
    })
}

/// What an agent tool shows of a file's kind and bytes. `disk`: the file in the folder.
pub fn entry(blobs: &Blobs, disk: Option<&Path>, f: &FileRow) -> Option<EntryStored> {
    let what = what(blobs, disk, f);
    let presence = presence(f);
    if what.is_none() && presence.is_none() {
        return None;
    }
    Some(EntryStored {
        kind: what.as_ref().map(|w| w.kind.into()),
        media_type: what.as_ref().map(|w| w.media_type.clone()),
        facts: what.and_then(|w| w.facts),
        presence: presence.map(Into::into),
        preview_path: preview_path(blobs, f),
        fetch_failed: fetch_failed(f),
    })
}

/// Why the team's newest version of a big file isn't fetched by itself, if it failed for good.
fn fetch_failed(f: &FileRow) -> Option<api::project_media::FetchFailedView> {
    match (f.fetch_failed, f.fetch_failed_version) {
        (Some(why), Some(v)) => Some(api::project_media::FetchFailedView::new(v, why)),
        _ => None,
    }
}

/// Whether a preview of the newest version may be asked of the server: it says it is ready.
pub fn preview_ready(f: &FileRow) -> bool {
    is_head(f) && f.head_preview == Some(PreviewState::Ready)
}
