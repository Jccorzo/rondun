//! Big project files in the bucket: where their bytes go, the team's room for them, how they are
//! sent in pieces, and the life of one upload.
//!
//! A file over [`MAX_FILE_BYTES`] is never sent in a write's JSON. Its machine (or browser) begins
//! an upload on the team server, sends the bytes straight to the bucket with signed links, and
//! commits; the server keeps a row that says what is there. The write's id is the upload's id and
//! the version's id, so a retry gets the same answer, and the bucket's object is named by it
//! ([`object_name`]). The server never hashes the bytes: it trusts the size the bucket reports,
//! and every reader checks the SHA-256 after a download, so a sender that lies about it only
//! makes a file its readers refuse.

use crate::project_file::{
    FileStatus, MAX_FILE_BYTES, MAX_FILES, PROJECT_FILES_FULL, TOP_FILE_BYTES, WriteOutcome,
    check_size, makes_live_file, outcome_of, size_words,
};
use crate::project_media::PreviewSize;
use crate::refusal::{Code, Refusal, refuse};
use crate::{Millis, closed_list};
use core::ops::Range;

// ---- The team's room in the bucket ----

/// The bytes one team keeps in the bucket: every kept version of every big file, and every open
/// upload's hold. Counted apart from the database's [`crate::project_file::MAX_TEAM_BYTES`];
/// previews are not counted. There is no limit per project: the owner set only this one.
pub const MAX_TEAM_BUCKET_BYTES: i64 = 20 * 1_024 * 1_048_576;

/// The sentence of `quota_full` when the team's bucket is full. As in the database, a deleted
/// file keeps its space until it is deleted permanently, and old versions count too.
pub const TEAM_BUCKET_FULL: &str = "This team's big files are full (20 GiB). A deleted file \
     keeps its space for 30 days: delete it permanently to free it now. Old versions take space \
     too: delete the ones you don't need.";

/// The guard of the bucket's room, read under the team's lock in the transaction that begins
/// the upload (and of any other move that adds bytes to the bucket: a restore of an old big
/// version). `team_bucket_bytes`: the team's bytes in the bucket now, every kept version and
/// every open upload's hold ([`holds_space`]), not counting this one; `size`: what this adds.
pub fn check_bucket_room(team_bucket_bytes: i64, size: i64) -> Result<(), Refusal> {
    if team_bucket_bytes.saturating_add(size) > MAX_TEAM_BUCKET_BYTES {
        return Err(Refusal::with_message(Code::QuotaFull, TEAM_BUCKET_FULL));
    }
    Ok(())
}

// ---- Sending in pieces ----

/// A file up to this size is sent in one request, with one link.
pub const ONE_REQUEST_MAX_BYTES: u64 = 64 * 1_048_576;
/// Above [`ONE_REQUEST_MAX_BYTES`], the size of every piece but the last, which is shorter or
/// the same. The bucket takes 5 MiB to 5 GiB a piece, all one size but the last.
pub const PIECE_BYTES: u64 = 16 * 1_048_576;
/// The smallest piece the bucket takes, except the last one of an upload.
pub const BUCKET_PIECE_MIN_BYTES: u64 = 5 * 1_048_576;
/// The most pieces one upload may have (the bucket's limit). A file of [`TOP_FILE_BYTES`] has
/// 320.
pub const MAX_PIECES: u32 = 10_000;
/// How long a signed link of the bucket works: to send a piece, to read a file or a preview.
/// Asking again gives fresh links.
pub const LINK_LIFE: Millis = Millis::minutes(15);

/// How the bytes of one big file are sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sending {
    /// One request with one link: the whole file, as piece 1.
    OneRequest,
    /// `count` pieces of [`PIECE_BYTES`], numbered from 1; the last one is shorter or the same.
    /// The bucket answers each with a tag, which the commit sends back.
    Pieces { count: u32 },
}

impl Sending {
    /// How many links the begin answers: 1 for one request.
    pub fn links(self) -> u32 {
        match self {
            Sending::OneRequest => 1,
            Sending::Pieces { count } => count,
        }
    }
}

/// How a file of `size` bytes is sent: in one request up to [`ONE_REQUEST_MAX_BYTES`], in pieces
/// above it. `None` for a size over [`TOP_FILE_BYTES`], which is never sent.
pub fn sending(size: u64) -> Option<Sending> {
    if size > TOP_FILE_BYTES as u64 {
        return None;
    }
    if size <= ONE_REQUEST_MAX_BYTES {
        return Some(Sending::OneRequest);
    }
    let count = size.div_ceil(PIECE_BYTES);
    let count = u32::try_from(count).ok().filter(|c| *c <= MAX_PIECES)?;
    Some(Sending::Pieces { count })
}

/// The bytes of piece `number` (from 1) of a file of `size` bytes: `start..end`, end not
/// included. One request is piece 1, the whole file. `None` for a number the file doesn't have.
pub fn piece_range(size: u64, number: u32) -> Option<Range<u64>> {
    match sending(size)? {
        Sending::OneRequest => (number == 1).then_some(0..size),
        Sending::Pieces { count } => {
            if number == 0 || number > count {
                return None;
            }
            let start = u64::from(number - 1) * PIECE_BYTES;
            Some(start..(start + PIECE_BYTES).min(size))
        }
    }
}

// ---- The life of one upload ----

closed_list! {
    /// An upload's stored state on the team server. Its id is the write's id.
    pub enum UploadState("project_file_upload_state") {
        /// Begun: its space is held and its links were given. Pieces may be in the bucket.
        Begun = "begun", "Sending",
        /// Committed: the version exists (or the file already had these bytes). Its hold became
        /// the version's bytes, or was let go.
        Committed = "committed", "Saved",
        /// Given up, by its sender or by time ([`ABANDON_AFTER`]). Its hold is let go; whatever
        /// reached the bucket is deleted.
        Abandoned = "abandoned", "Abandoned",
    }
}

closed_list! {
    /// What an upload reads as now: its stored state, except that a begun upload older than
    /// [`ABANDON_AFTER`] reads `expired`, even before the sweep moves it. Computed when read
    /// ([`upload_status`], the SQL rule `file_upload_status`), never stored.
    pub enum UploadStatus("project_file_upload_status") {
        Begun = "begun", "Sending",
        Expired = "expired", "Not finished within a day",
        Committed = "committed", "Saved",
        Abandoned = "abandoned", "Abandoned",
    }
}

/// A begun upload that hasn't committed after this long lets go of its space: it reads
/// `expired`, and the sweep abandons it. The bucket's own rule removes unfinished pieces after
/// the same day.
pub const ABANDON_AFTER: Millis = Millis::DAY;

/// The rule `file_upload_status(state, time_left)`. `time_left` is `begun_at + ABANDON_AFTER >
/// now`, read with the server's one clock. The same text is `sql/file_upload_status.sql`.
pub fn upload_status(state: UploadState, time_left: bool) -> UploadStatus {
    match state {
        UploadState::Begun if time_left => UploadStatus::Begun,
        UploadState::Begun => UploadStatus::Expired,
        UploadState::Committed => UploadStatus::Committed,
        UploadState::Abandoned => UploadStatus::Abandoned,
    }
}

/// `time_left` for [`upload_status`]: the upload began less than [`ABANDON_AFTER`] ago.
pub fn upload_time_left(begun_at: Millis, now: Millis) -> bool {
    abandon_at(begun_at).is_after(now)
}

/// When a begun upload stops holding space.
pub fn abandon_at(begun_at: Millis) -> Millis {
    begun_at + ABANDON_AFTER
}

/// Whether an upload holds space in the team's bucket now: only one that is begun and not
/// expired. The server sums the sizes of these with the kept versions for
/// [`check_bucket_room`].
pub fn holds_space(status: UploadStatus) -> bool {
    status == UploadStatus::Begun
}

/// The sentence of a commit, or a begin again, of an upload that was given up.
pub const UPLOAD_ABANDONED: &str =
    "This upload was abandoned. Send the file again, with a new write id.";

/// The sentence of a commit of an upload that ran out ([`ABANDON_AFTER`]).
pub const UPLOAD_EXPIRED: &str = "This upload wasn't finished within a day, so its space was let go. Send the file again, with a new write id.";

/// The sentence of a commit when the bucket holds another size than the upload said. The
/// server deletes what is in the bucket and abandons the upload.
pub fn upload_size_differs(said: i64, found: Option<i64>) -> String {
    match found {
        Some(found) => format!(
            "The file storage holds {} for this upload, not the {} it said. Send the file again, with a new write id.",
            size_words(found),
            size_words(said)
        ),
        None => {
            "Nothing reached the file storage for this upload. Send every piece, then commit again."
                .to_owned()
        }
    }
}

/// A move of an upload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UploadMove {
    /// The sender says every piece is sent. The server has joined the pieces (or found the one
    /// request's object) and asked the bucket the object's size: `found`, `None` when there is
    /// none. `said`: the size the begin declared. `time_left`: as for [`upload_status`].
    Commit {
        time_left: bool,
        said: i64,
        found: Option<i64>,
    },
    /// The sender gives up: its person, or its machine when the file changed or was deleted
    /// before it was sent.
    Abandon,
    /// The sweep, once the upload is [`UploadStatus::Expired`].
    Expire { time_left: bool },
}

/// The one function that moves an upload. The server puts `from` in its `WHERE`. A repeated
/// commit of a committed upload answers what the first one answered; a repeated abandon is the
/// same answer.
///
/// A commit whose object has no size yet (`found: None`) changes nothing: the sender can still
/// send what is missing. A commit whose object has another size is refused; the server then
/// deletes the object and moves the upload with [`UploadMove::Abandon`].
pub fn upload_step(from: UploadState, mv: UploadMove) -> Result<UploadState, Refusal> {
    use UploadState as S;
    match (from, mv) {
        (
            S::Begun,
            UploadMove::Commit {
                time_left: false, ..
            },
        ) => Err(Refusal::with_message(Code::Expired, UPLOAD_EXPIRED)),
        (
            S::Begun,
            UploadMove::Commit {
                said,
                found: Some(found),
                ..
            },
        ) if found == said => Ok(S::Committed),
        (S::Begun, UploadMove::Commit { said, found, .. }) => Err(Refusal::with_message(
            if found.is_none() {
                Code::WrongState
            } else {
                Code::BadInput
            },
            upload_size_differs(said, found),
        )),
        (S::Committed, UploadMove::Commit { .. }) => Ok(S::Committed),
        (S::Abandoned, UploadMove::Commit { .. }) => {
            Err(Refusal::with_message(Code::WrongState, UPLOAD_ABANDONED))
        }
        (S::Begun | S::Abandoned, UploadMove::Abandon) => Ok(S::Abandoned),
        (S::Committed, UploadMove::Abandon | UploadMove::Expire { .. }) => Err(
            Refusal::with_message(Code::WrongState, "This upload is saved already."),
        ),
        (S::Begun, UploadMove::Expire { time_left: false }) => Ok(S::Abandoned),
        (S::Begun, UploadMove::Expire { time_left: true }) => refuse(Code::WrongState),
        (S::Abandoned, UploadMove::Expire { .. }) => Ok(S::Abandoned),
    }
}

/// An upload with this write id that exists already.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UploadAgain {
    /// Its path, base version, size, SHA-256 and executable flag equal this begin's.
    pub same: bool,
    /// Its status now ([`upload_status`]).
    pub status: UploadStatus,
}

/// What `PUT …/files/{file}/uploads/{write}` finds, read under the project's and the team's
/// locks. The caller runs [`crate::project_file::check_path`] on the path first, and checks the
/// reader may write there ([`crate::project_file::can_write`], [`crate::project::agent_reach`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UploadBeginFacts {
    /// An upload with this write id already exists.
    pub again: Option<UploadAgain>,
    /// A version made by a write (not by an upload) already has this id.
    pub id_used_by_write: bool,
    /// The size the sender declares.
    pub size: i64,
    /// The file with this id, if it exists: its status now. Its head is read at commit: a base
    /// that is old by then makes a conflict copy.
    pub file: Option<FileStatus>,
    /// No file has this id and no live file of the same audience has this path: the commit
    /// would make one more live file.
    pub new_file: bool,
    pub live_files: usize,
    /// The team's bytes in the bucket now, as [`check_bucket_room`] takes them.
    pub team_bucket_bytes: i64,
}

/// What a begin does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UploadBegin {
    /// A new upload: its row is `begun`, its size held, in the same transaction.
    Created,
    /// The same upload again, still begun: the same row, with fresh links. Pieces the bucket
    /// has already are kept; the sender sends only what is missing.
    Again,
    /// The same upload again, already committed: the answer is what the commit answered (the
    /// file written, or the 409 `stale` with its conflict copy).
    Committed,
}

/// The sentence of a begin for a file that goes in a write ([`crate::project_file::place_for`]).
pub const UPLOAD_TOO_SMALL: &str = "A file of 1 MiB or less is sent in a write, not in an upload.";

/// The guard of beginning an upload. Nothing a refused begin stores. The space is held by the
/// same transaction that makes the row; the files limit is checked again at commit, when a
/// conflict copy or a restore may need a place too.
pub fn upload_begin(f: &UploadBeginFacts) -> Result<UploadBegin, Refusal> {
    if let Some(again) = f.again {
        if !again.same {
            return refuse(Code::IdReused);
        }
        return match again.status {
            UploadStatus::Begun => Ok(UploadBegin::Again),
            UploadStatus::Committed => Ok(UploadBegin::Committed),
            UploadStatus::Expired => Err(Refusal::with_message(Code::Expired, UPLOAD_EXPIRED)),
            UploadStatus::Abandoned => {
                Err(Refusal::with_message(Code::WrongState, UPLOAD_ABANDONED))
            }
        };
    }
    if f.id_used_by_write {
        return refuse(Code::IdReused);
    }
    check_size(f.size)?;
    if f.size <= MAX_FILE_BYTES as i64 {
        return Err(Refusal::with_message(Code::BadInput, UPLOAD_TOO_SMALL));
    }
    if f.file == Some(FileStatus::Gone) {
        return refuse(Code::NotFound);
    }
    if f.new_file && f.live_files + 1 > MAX_FILES {
        return Err(Refusal::with_message(Code::QuotaFull, PROJECT_FILES_FULL));
    }
    check_bucket_room(f.team_bucket_bytes, f.size)?;
    Ok(UploadBegin::Created)
}

/// What a commit finds, read under the project's and the file's locks, once [`upload_step`]
/// allowed it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UploadCommitFacts {
    /// The file with this id, if it exists: its status now and its head version.
    pub file: Option<(FileStatus, i64)>,
    /// No file has this id, and another live file of the same audience has this path: its head.
    pub path_taken_by: Option<i64>,
    /// The SHA-256 and the executable flag equal the head version's.
    pub same_as_head: bool,
    /// The version the sender saw when it began. 0: none.
    pub base_version: i64,
    pub live_files: usize,
}

/// What a commit makes, by the same table as a write ([`crate::project_file::write`]): a new
/// file, the next version, a deleted file back, a conflict copy that keeps the uploaded bytes
/// (409 `stale`, as a write), or nothing when the file already has these bytes (`unchanged`:
/// the server deletes the object and lets the hold go). The bytes are not counted again: the
/// begin held them. The files limit is checked here; a refused commit lets the hold go too.
pub fn upload_commit(f: &UploadCommitFacts) -> Result<WriteOutcome, Refusal> {
    let outcome = outcome_of(f.file, f.path_taken_by, f.same_as_head, f.base_version)?;
    if makes_live_file(outcome) && f.live_files + 1 > MAX_FILES {
        return Err(Refusal::with_message(Code::QuotaFull, PROJECT_FILES_FULL));
    }
    Ok(outcome)
}

// ---- Names in the bucket ----

/// The prefix of every object of one project: deleting a project deletes every object under it.
pub fn project_prefix(project: &str) -> String {
    format!("projects/{project}/")
}

/// The prefix of every object of one file: its versions and their previews. Deleting a file
/// permanently deletes every object under it.
pub fn file_prefix(project: &str, file: &str) -> String {
    format!("projects/{project}/{file}/")
}

/// The object of one version's bytes: `projects/<project>/<file>/<write>`, the ids in their
/// usual lower-case text. One object per version, so purging a version is one delete.
pub fn object_name(project: &str, file: &str, write: &str) -> String {
    format!("projects/{project}/{file}/{write}")
}

/// The object of one preview of a version: `projects/<project>/<file>/<write>.<size>.jpg`,
/// beside the version's own object. Previews exist for versions in the database too.
pub fn preview_object_name(project: &str, file: &str, write: &str, size: PreviewSize) -> String {
    format!(
        "projects/{project}/{file}/{write}.{}.jpg",
        crate::ClosedList::as_str(size)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ClosedList;

    const MIB: u64 = 1_048_576;

    #[test]
    fn the_numbers_are_the_owners() {
        assert_eq!(MAX_TEAM_BUCKET_BYTES, 21_474_836_480);
        assert_eq!(PIECE_BYTES, 16 * MIB);
        assert_eq!(ONE_REQUEST_MAX_BYTES, 64 * MIB);
        assert_eq!(MAX_PIECES, 10_000);
        assert_eq!(LINK_LIFE, Millis(900_000));
        assert_eq!(ABANDON_AFTER, Millis(86_400_000));
        const { assert!(PIECE_BYTES >= BUCKET_PIECE_MIN_BYTES) };
        // The top size fits in far fewer pieces than the bucket allows.
        assert_eq!(
            sending(TOP_FILE_BYTES as u64),
            Some(Sending::Pieces { count: 320 })
        );
    }

    #[test]
    fn pieces_at_the_edges() {
        // 0 and 1 byte: one request (such a file goes in a write, but the rule still answers).
        assert_eq!(sending(0), Some(Sending::OneRequest));
        assert_eq!(piece_range(0, 1), Some(0..0));
        assert_eq!(sending(1), Some(Sending::OneRequest));
        assert_eq!(piece_range(1, 1), Some(0..1));
        assert_eq!(piece_range(1, 2), None);
        assert_eq!(piece_range(1, 0), None);
        // Exactly one piece's size, and up to 64 MiB: one request.
        assert_eq!(sending(PIECE_BYTES), Some(Sending::OneRequest));
        assert_eq!(piece_range(PIECE_BYTES, 1), Some(0..PIECE_BYTES));
        assert_eq!(sending(64 * MIB), Some(Sending::OneRequest));
        assert_eq!(piece_range(64 * MIB, 1), Some(0..64 * MIB));
        // One byte over: five pieces, the last of one byte.
        let over = 64 * MIB + 1;
        assert_eq!(sending(over), Some(Sending::Pieces { count: 5 }));
        assert_eq!(Sending::Pieces { count: 5 }.links(), 5);
        assert_eq!(Sending::OneRequest.links(), 1);
        assert_eq!(piece_range(over, 1), Some(0..16 * MIB));
        assert_eq!(piece_range(over, 4), Some(48 * MIB..64 * MIB));
        assert_eq!(piece_range(over, 5), Some(64 * MIB..over));
        assert_eq!(piece_range(over, 6), None);
        assert_eq!(piece_range(over, 0), None);
        // A whole number of pieces: the last one is full.
        assert_eq!(sending(80 * MIB), Some(Sending::Pieces { count: 5 }));
        assert_eq!(piece_range(80 * MIB, 5), Some(64 * MIB..80 * MIB));
        // 5 GiB: 320 full pieces; one byte more is never sent.
        let top = TOP_FILE_BYTES as u64;
        assert_eq!(piece_range(top, 320), Some(top - PIECE_BYTES..top));
        assert_eq!(piece_range(top, 321), None);
        assert_eq!(sending(top + 1), None);
        assert_eq!(piece_range(top + 1, 1), None);
    }

    #[test]
    fn every_piece_but_the_last_is_full_and_they_cover_the_file() {
        for size in [
            64 * MIB + 1,
            100 * MIB + 7,
            1_000 * MIB,
            TOP_FILE_BYTES as u64,
        ] {
            let Some(Sending::Pieces { count }) = sending(size) else {
                panic!("{size}")
            };
            let mut next = 0;
            for n in 1..=count {
                let r = piece_range(size, n).unwrap();
                assert_eq!(r.start, next);
                if n < count {
                    assert_eq!(r.end - r.start, PIECE_BYTES);
                } else {
                    assert!(r.end - r.start <= PIECE_BYTES && r.end > r.start);
                }
                next = r.end;
            }
            assert_eq!(next, size);
        }
    }

    #[test]
    fn the_bucket_room_is_the_teams_twenty_gib() {
        assert!(check_bucket_room(0, MAX_TEAM_BUCKET_BYTES).is_ok());
        assert!(check_bucket_room(MAX_TEAM_BUCKET_BYTES - 10, 10).is_ok());
        let full = check_bucket_room(MAX_TEAM_BUCKET_BYTES - 10, 11).unwrap_err();
        assert_eq!(full.code, Code::QuotaFull);
        assert_eq!(full.message, TEAM_BUCKET_FULL);
        assert!(TEAM_BUCKET_FULL.contains("20 GiB"));
        assert!(check_bucket_room(i64::MAX, 1).is_err());
    }

    #[test]
    fn an_upload_reads_expired_a_day_after_it_began() {
        let begun = Millis(1_000);
        assert!(upload_time_left(
            begun,
            Millis(1_000) + ABANDON_AFTER - Millis(1)
        ));
        assert!(!upload_time_left(begun, Millis(1_000) + ABANDON_AFTER));
        for &state in UploadState::ALL {
            for left in [false, true] {
                let status = upload_status(state, left);
                let want = match (state, left) {
                    (UploadState::Begun, true) => UploadStatus::Begun,
                    (UploadState::Begun, false) => UploadStatus::Expired,
                    (UploadState::Committed, _) => UploadStatus::Committed,
                    (UploadState::Abandoned, _) => UploadStatus::Abandoned,
                };
                assert_eq!(status, want);
                assert_eq!(holds_space(status), status == UploadStatus::Begun);
            }
        }
    }

    #[test]
    fn every_state_and_move_of_an_upload_is_decided() {
        use UploadState as S;
        let commit = |time_left, found| UploadMove::Commit {
            time_left,
            said: 5 * MIB as i64,
            found,
        };
        let size = Some(5 * MIB as i64);
        let other = Some(5 * MIB as i64 - 1);
        let ok = |from, mv| upload_step(from, mv).unwrap();
        let no = |from, mv| upload_step(from, mv).unwrap_err().code;
        assert_eq!(ok(S::Begun, commit(true, size)), S::Committed);
        assert_eq!(no(S::Begun, commit(false, size)), Code::Expired);
        assert_eq!(no(S::Begun, commit(true, other)), Code::BadInput);
        assert_eq!(no(S::Begun, commit(true, None)), Code::WrongState);
        assert_eq!(ok(S::Committed, commit(true, size)), S::Committed);
        assert_eq!(ok(S::Committed, commit(false, None)), S::Committed);
        assert_eq!(no(S::Abandoned, commit(true, size)), Code::WrongState);
        assert_eq!(ok(S::Begun, UploadMove::Abandon), S::Abandoned);
        assert_eq!(ok(S::Abandoned, UploadMove::Abandon), S::Abandoned);
        assert_eq!(no(S::Committed, UploadMove::Abandon), Code::WrongState);
        let expire = |time_left| UploadMove::Expire { time_left };
        assert_eq!(ok(S::Begun, expire(false)), S::Abandoned);
        assert_eq!(no(S::Begun, expire(true)), Code::WrongState);
        assert_eq!(ok(S::Abandoned, expire(true)), S::Abandoned);
        assert_eq!(ok(S::Abandoned, expire(false)), S::Abandoned);
        assert_eq!(no(S::Committed, expire(false)), Code::WrongState);
        let differs = upload_step(S::Begun, commit(true, other)).unwrap_err();
        assert!(differs.message.contains("5.0 MiB"), "{}", differs.message);
    }

    fn begin() -> UploadBeginFacts {
        UploadBeginFacts {
            again: None,
            id_used_by_write: false,
            size: 10 * MIB as i64,
            file: None,
            new_file: true,
            live_files: 10,
            team_bucket_bytes: 0,
        }
    }

    #[test]
    fn a_begin_is_checked_and_a_retry_gets_the_same_upload() {
        assert_eq!(upload_begin(&begin()), Ok(UploadBegin::Created));
        let again = |same, status| UploadBeginFacts {
            again: Some(UploadAgain { same, status }),
            ..begin()
        };
        assert_eq!(
            upload_begin(&again(true, UploadStatus::Begun)),
            Ok(UploadBegin::Again)
        );
        assert_eq!(
            upload_begin(&again(true, UploadStatus::Committed)),
            Ok(UploadBegin::Committed)
        );
        let code = |f: UploadBeginFacts| upload_begin(&f).unwrap_err().code;
        assert_eq!(code(again(true, UploadStatus::Expired)), Code::Expired);
        assert_eq!(code(again(true, UploadStatus::Abandoned)), Code::WrongState);
        assert_eq!(code(again(false, UploadStatus::Begun)), Code::IdReused);
        assert_eq!(
            code(UploadBeginFacts {
                id_used_by_write: true,
                ..begin()
            }),
            Code::IdReused
        );
        // A size: over 1 MiB and at most 5 GiB.
        let sized = |size| UploadBeginFacts { size, ..begin() };
        let small = upload_begin(&sized(MAX_FILE_BYTES as i64)).unwrap_err();
        assert_eq!(small.code, Code::BadInput);
        assert_eq!(small.message, UPLOAD_TOO_SMALL);
        assert!(upload_begin(&sized(MAX_FILE_BYTES as i64 + 1)).is_ok());
        assert!(upload_begin(&sized(TOP_FILE_BYTES)).is_ok());
        assert_eq!(code(sized(TOP_FILE_BYTES + 1)), Code::BadInput);
        assert_eq!(code(sized(-1)), Code::BadInput);
        assert_eq!(
            code(UploadBeginFacts {
                file: Some(FileStatus::Gone),
                new_file: false,
                ..begin()
            }),
            Code::NotFound
        );
        // A deleted file may be brought back; a live one may get a new version.
        for status in [FileStatus::Deleted, FileStatus::Live] {
            assert!(
                upload_begin(&UploadBeginFacts {
                    file: Some(status),
                    new_file: false,
                    ..begin()
                })
                .is_ok()
            );
        }
        // Limits: one more file, and the bucket's room.
        let full = UploadBeginFacts {
            live_files: MAX_FILES,
            ..begin()
        };
        assert_eq!(code(full), Code::QuotaFull);
        assert!(
            upload_begin(&UploadBeginFacts {
                new_file: false,
                file: Some(FileStatus::Live),
                ..full
            })
            .is_ok()
        );
        let no_room = upload_begin(&UploadBeginFacts {
            team_bucket_bytes: MAX_TEAM_BUCKET_BYTES - 1,
            ..begin()
        })
        .unwrap_err();
        assert_eq!(no_room.message, TEAM_BUCKET_FULL);
    }

    #[test]
    fn a_commit_makes_what_a_write_would() {
        let f = UploadCommitFacts {
            file: Some((FileStatus::Live, 3)),
            path_taken_by: None,
            same_as_head: false,
            base_version: 3,
            live_files: 10,
        };
        assert_eq!(upload_commit(&f), Ok(WriteOutcome::NewVersion));
        let old_base = UploadCommitFacts {
            base_version: 2,
            ..f
        };
        assert_eq!(upload_commit(&old_base), Ok(WriteOutcome::ConflictCopy));
        assert_eq!(
            upload_commit(&UploadCommitFacts {
                same_as_head: true,
                ..f
            }),
            Ok(WriteOutcome::Unchanged)
        );
        let new = UploadCommitFacts {
            file: None,
            base_version: 0,
            ..f
        };
        assert_eq!(upload_commit(&new), Ok(WriteOutcome::Created));
        assert_eq!(
            upload_commit(&UploadCommitFacts {
                path_taken_by: Some(4),
                ..new
            }),
            Ok(WriteOutcome::ConflictCopy)
        );
        assert_eq!(
            upload_commit(&UploadCommitFacts {
                file: Some((FileStatus::Deleted, 4)),
                ..f
            }),
            Ok(WriteOutcome::Restored)
        );
        assert_eq!(
            upload_commit(&UploadCommitFacts {
                file: Some((FileStatus::Gone, 4)),
                ..f
            })
            .unwrap_err()
            .code,
            Code::NotFound
        );
        // The files limit: a copy needs a place; a new version doesn't.
        let full = |g: UploadCommitFacts| UploadCommitFacts {
            live_files: MAX_FILES,
            ..g
        };
        assert_eq!(
            upload_commit(&full(old_base)).unwrap_err().code,
            Code::QuotaFull
        );
        assert_eq!(upload_commit(&full(f)), Ok(WriteOutcome::NewVersion));
    }

    #[test]
    fn object_names_come_from_ids() {
        let (p, f, w) = (
            "9a0e0000-0000-4000-8000-000000000001",
            "f11e0000-0000-4000-8000-000000000001",
            "e1e00000-0000-4000-8000-000000000008",
        );
        let object = object_name(p, f, w);
        assert_eq!(object, format!("projects/{p}/{f}/{w}"));
        assert!(object.starts_with(&file_prefix(p, f)));
        assert!(file_prefix(p, f).starts_with(&project_prefix(p)));
        for size in PreviewSize::ALL {
            let preview = preview_object_name(p, f, w, *size);
            assert_eq!(
                preview,
                format!("projects/{p}/{f}/{w}.{}.jpg", size.as_str())
            );
            assert!(preview.starts_with(&object));
        }
        assert_ne!(
            preview_object_name(p, f, w, PreviewSize::Large),
            preview_object_name(p, f, w, PreviewSize::Small)
        );
    }
}
