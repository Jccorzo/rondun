//! Checkpoints: the saved code (and, if chosen, conversation) of a session, numbered per session
//! (plan 01, 3.7 and 6).

use crate::refusal::{Code, Refusal, refuse};
use crate::{Millis, closed_list};

closed_list! {
    /// A checkpoint's stored state. Its sealed key and facts exist exactly in `uploading` and
    /// `stored`: leaving `stored` destroys the key in the same write.
    pub enum CheckpointState("checkpoint_state") {
        Uploading = "uploading", "Uploading",
        Stored = "stored", "Saved",
        Abandoned = "abandoned", "Abandoned",
        Deleting = "deleting", "Deleting",
        Deleted = "deleted", "Deleted",
    }
}

impl CheckpointState {
    /// Whether the row still holds its sealed data key and its facts.
    pub fn holds_key(self) -> bool {
        matches!(self, CheckpointState::Uploading | CheckpointState::Stored)
    }
}

closed_list! {
    /// What one checkpoint holds. `requests` and `conversation` each have a conversation part
    /// (files [`is_conversation_file`] names): `requests` only [`REQUESTS_FILE`], what the person
    /// typed; `conversation` the whole redacted conversation too.
    pub enum CheckpointMode("checkpoint_mode") {
        Code = "code", "Code",
        Requests = "requests", "Code and requests",
        Conversation = "conversation", "Code and conversation",
    }
}

impl CheckpointMode {
    /// How much it holds, for comparing two modes: code, then requests, then the conversation.
    pub fn holds(self) -> u8 {
        match self {
            CheckpointMode::Code => 1,
            CheckpointMode::Requests => 2,
            CheckpointMode::Conversation => 3,
        }
    }

    /// Whether it has a conversation part, which only its person and whoever continues the work
    /// read, and which goes before its code ([`kept`], [`conversation_access`]).
    pub fn has_conversation(self) -> bool {
        self != CheckpointMode::Code
    }

    /// Whether a checkpoint in this mode may hold the file `name`.
    pub fn may_hold(self, name: &str) -> bool {
        match self {
            CheckpointMode::Code => !is_conversation_file(name),
            CheckpointMode::Requests => !is_conversation_file(name) || name == REQUESTS_FILE,
            CheckpointMode::Conversation => true,
        }
    }
}

/// The file of a `requests` checkpoint that holds what the person typed, word for word and
/// redacted. A conversation file ([`is_conversation_file`]): read, kept and deleted as one.
pub const REQUESTS_FILE: &str = "conversation-requests.json";

/// The largest facts document, in bytes (`octet_length(facts::text) <= 65536`).
pub const FACTS_MAX_BYTES: usize = 65_536;
/// An upload that hasn't finished after this long is abandoned by the sweep.
pub const ABANDON_AFTER: Millis = Millis::HOUR;
/// On a machine: checkpoints older than this are deleted first (plan 01, 2 "Storage").
pub const LOCAL_KEEP: Millis = Millis::days(14);

// ---- Retention (plan 01, 6) ----
//
// How long the server keeps a checkpoint is read now, from facts that only move forward, never
// fixed when it was saved: `kept` is the one definition, for the server's readers, its sweep and
// any client that wants to know what the server still has.

/// Kept at most this long after its session's last event. An admin can shorten it
/// (`repository::Settings::keep`).
pub const KEEP_AFTER_LAST_EVENT: Millis = Millis::days(30);
/// Kept at most this long after its item is done (closed or gone).
pub const KEEP_AFTER_DONE: Millis = Millis::days(14);
/// Never kept longer than this after it began: the facts' limit. Facts go with their checkpoint.
pub const KEEP_AT_MOST: Millis = Millis::days(90);
/// Code checkpoints kept per session: an older one is gone once the third newer one is stored.
/// So are `requests` ones: each holds every request of its session so far. A checkpoint with its
/// conversation is kept while it lasts: its parts build the conversation.
pub const CODE_KEPT_PER_SESSION: usize = 3;
/// A member who leaves: their conversations are kept this long, then deleted. Code stays until
/// its normal date. Joining again within it keeps them.
pub const CONVERSATION_AFTER_LEAVING: Millis = Millis::days(7);

/// The file of a checkpoint that holds the conversation or a part of it: its name starts with
/// `conversation`. A `code` checkpoint has none; every other file is code or facts.
pub fn is_conversation_file(name: &str) -> bool {
    name.starts_with("conversation")
}

/// What retention reads about one checkpoint. Each fact only moves forward, so a verdict read
/// later never brings back a checkpoint an earlier one called gone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeepFacts {
    pub mode: CheckpointMode,
    pub created_at: Millis,
    /// The newest event of its session.
    pub session_last_event_at: Millis,
    /// When its item stopped being open (closed or gone); `None` while open or without an item.
    pub item_done_at: Option<Millis>,
    /// When the third newer checkpoint of its session was stored (stored once counts, even if
    /// deleted since); `None` while it is among the newest three.
    pub third_newer_stored_at: Option<Millis>,
    /// The repository's `keep` setting.
    pub keep: Millis,
    /// When the repository last stopped saving code (`off`), if after this checkpoint began.
    pub code_cut_at: Option<Millis>,
    /// When the repository last stopped saving conversations, if after this checkpoint began.
    pub conversation_cut_at: Option<Millis>,
    /// When the person who saved it left the team, the first time after it began and not
    /// undone by joining again within [`CONVERSATION_AFTER_LEAVING`].
    pub saver_left_at: Option<Millis>,
}

/// Until when the server keeps a checkpoint, and its conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Kept {
    /// Past this the checkpoint is gone ([`readable`]).
    pub until: Millis,
    /// Past this its conversation part is gone, while its code may stay. `None` for a `code` one.
    pub conversation_until: Option<Millis>,
}

impl Kept {
    /// Whether the conversation can be read now (the checkpoint must be [`readable`] too).
    pub fn conversation_readable(&self, now: Millis) -> bool {
        self.conversation_until.is_some_and(|t| t.is_after(now))
    }
}

/// The one retention rule (plan 01, 6). The earliest of: 30 days (or the repository's shorter
/// `keep`) after the session's last event; 14 days (or `keep`, if shorter) after the item is
/// done; 90 days after it began; a code checkpoint once three newer ones of its session were
/// stored; the moment its repository turned checkpoints off. The conversation goes earlier: when
/// the repository stops saving conversations, or 7 days after its person left the team.
pub fn kept(f: &KeepFacts) -> Kept {
    let keep = f.keep.min(KEEP_AFTER_LAST_EVENT);
    let mut until = (f.session_last_event_at + keep).min(f.created_at + KEEP_AT_MOST);
    if let Some(done) = f.item_done_at {
        until = until.min(done + KEEP_AFTER_DONE.min(keep));
    }
    if f.mode != CheckpointMode::Conversation
        && let Some(t) = f.third_newer_stored_at
    {
        until = until.min(t);
    }
    if let Some(t) = f.code_cut_at {
        until = until.min(t);
    }
    let conversation_until = f.mode.has_conversation().then(|| {
        let mut c = until;
        if let Some(t) = f.conversation_cut_at {
            c = c.min(t);
        }
        if let Some(left) = f.saver_left_at {
            c = c.min(left + CONVERSATION_AFTER_LEAVING);
        }
        c
    });
    Kept {
        until,
        conversation_until,
    }
}

/// Dropping a checkpoint's conversation while its code stays: `stored` with `conversation` or
/// `requests` becomes `stored` with `code`, and the conversation's files go at the next sweep. Repeated, it
/// answers the same. Only a stored checkpoint has a conversation to drop.
pub fn drop_conversation(
    state: CheckpointState,
    mode: CheckpointMode,
) -> Result<CheckpointMode, Refusal> {
    match (state, mode) {
        (CheckpointState::Stored, _) => Ok(CheckpointMode::Code),
        _ => refuse(Code::WrongState),
    }
}

closed_list! {
    /// Whether a reader gets a checkpoint's conversation, and if not, why.
    pub enum ConversationAccess("conversation_access") {
        Included = "included", "Included",
        /// Saved without one: the repository saves code only, or the person chose so.
        NotSaved = "not_saved", "Not stored for this team",
        /// It was stored and is deleted now (retention, the setting, its person left).
        Deleted = "deleted", "Deleted",
        /// Only its own person and whoever continues the work read it (plan 02, 5).
        NotYours = "not_yours", "Only its person and whoever continues the work can read it",
    }
}

/// Who reads a checkpoint's conversation: its own person, or the person whose session holds the
/// item now (continues the work). Being an admin opens nothing (plan 02, 5).
pub fn conversation_access(
    mode: CheckpointMode,
    kept: &Kept,
    dropped: bool,
    is_saver: bool,
    continues: bool,
    now: Millis,
) -> ConversationAccess {
    match mode {
        CheckpointMode::Code if dropped => ConversationAccess::Deleted,
        CheckpointMode::Code => ConversationAccess::NotSaved,
        _ if !kept.conversation_readable(now) => ConversationAccess::Deleted,
        _ if is_saver || continues => ConversationAccess::Included,
        _ => ConversationAccess::NotYours,
    }
}

/// What a repeated begin finds at `(session, seq)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Existing {
    pub state: CheckpointState,
    /// The stored manifest hash equals the one sent now.
    pub same_manifest: bool,
}

/// The outcome of a begin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BeginOutcome {
    /// A new row in `uploading`.
    Created,
    /// The same `seq` with the same manifest: 200, the same answer again.
    Same,
}

/// The session a checkpoint begins for, as the server reads it in the begin's transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BeginSession {
    /// It may write (`session::SessionStatus::may_write`).
    Open,
    /// It is closed, and a join carried it closed (`moves::join_takes_session`): it may store
    /// one checkpoint, its newest on the machine, while the server would keep it.
    ///
    /// - `carried`: the session's row was made by a join, not by the batch (the server keeps
    ///   this on the row).
    /// - `has_checkpoint`: it has a checkpoint row already, in any state.
    /// - `last_event_at`, `keep`: its last event and its repository's `keep` setting.
    Closed {
        carried: bool,
        has_checkpoint: bool,
        last_event_at: Millis,
        keep: Millis,
        now: Millis,
    },
}

/// The guard for beginning a checkpoint: an open session, or a session a join carried closed
/// that has no checkpoint yet, within the keep time after its last event (the shorter of `keep`
/// and [`KEEP_AFTER_LAST_EVENT`]). At the same `(session, seq)` the same manifest gives the same
/// answer and another manifest gets 409 `id_reused`. Every other closed session gets
/// `session_over`, and so does a second checkpoint of a carried one: the machine sends only
/// its newest (`upload_plan`), so a second is a bug or an old one.
pub fn begin(session: BeginSession, existing: Option<Existing>) -> Result<BeginOutcome, Refusal> {
    match existing {
        Some(Existing {
            same_manifest: false,
            ..
        }) => refuse(Code::IdReused),
        Some(Existing {
            same_manifest: true,
            ..
        }) => Ok(BeginOutcome::Same),
        None => match session {
            BeginSession::Open => Ok(BeginOutcome::Created),
            BeginSession::Closed {
                carried: true,
                has_checkpoint: false,
                last_event_at,
                keep,
                now,
            } if (last_event_at + keep.min(KEEP_AFTER_LAST_EVENT)).is_after(now) => {
                Ok(BeginOutcome::Created)
            }
            BeginSession::Closed { .. } => refuse(Code::SessionOver),
        },
    }
}

/// A move of a checkpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckpointMove {
    /// The session finished its uploads, and the server checked each file's size.
    /// `uploading → stored`.
    Commit { files_present: bool },
    /// The sweep, an hour after the begin. `uploading → abandoned`; key and facts cleared.
    Abandon { begun_at: Millis, now: Millis },
    /// Retention, its person or an admin. `stored → deleting`; key and facts cleared in the same
    /// write.
    Delete,
    /// The sweep, once the bucket confirms. `deleting → deleted`.
    Purged,
}

/// The one function that moves a checkpoint.
pub fn checkpoint_step(
    from: CheckpointState,
    mv: CheckpointMove,
) -> Result<CheckpointState, Refusal> {
    use CheckpointState as S;
    match (from, mv) {
        (
            S::Uploading,
            CheckpointMove::Commit {
                files_present: true,
            },
        ) => Ok(S::Stored),
        (
            S::Uploading,
            CheckpointMove::Commit {
                files_present: false,
            },
        ) => Err(Refusal::with_message(
            Code::WrongState,
            "Some files of this checkpoint were not uploaded.",
        )),
        // A repeated commit answers 200.
        (S::Stored, CheckpointMove::Commit { .. }) => Ok(S::Stored),
        (S::Uploading, CheckpointMove::Abandon { begun_at, now }) => {
            if (begun_at + ABANDON_AFTER).is_after(now) {
                refuse(Code::WrongState)
            } else {
                Ok(S::Abandoned)
            }
        }
        (S::Stored, CheckpointMove::Delete) => Ok(S::Deleting),
        (S::Deleting | S::Deleted, CheckpointMove::Delete) => Ok(from),
        (S::Deleting, CheckpointMove::Purged) => Ok(S::Deleted),
        _ => refuse(Code::WrongState),
    }
}

/// Whether a checkpoint can be read now. Past `delete_after`, every reader treats it as gone,
/// even if the sweep is late.
pub fn readable(state: CheckpointState, delete_after: Millis, now: Millis) -> bool {
    state == CheckpointState::Stored && delete_after.is_after(now)
}

/// The checkpoint a takeover continues from: the newest readable one, never one still uploading.
/// Each entry is `(seq, state, delete_after)`.
pub fn newest_readable(checkpoints: &[(i64, CheckpointState, Millis)], now: Millis) -> Option<i64> {
    checkpoints
        .iter()
        .filter(|(_, state, delete_after)| readable(*state, *delete_after, now))
        .map(|(seq, _, _)| *seq)
        .max()
}

closed_list! {
    /// Whether a checkpoint saved on a machine has reached the team server (plan 01, 6: the core
    /// uploads what the hooks save). Kept beside the checkpoint on the machine; only the core's
    /// upload pass moves it, with [`checkpoint_upload_step`].
    pub enum CheckpointUpload("checkpoint_upload") {
        Waiting = "waiting", "Waiting to send",
        Sent = "sent", "On the team server",
        Refused = "refused", "Refused by the team server",
        Skipped = "skipped", "Not sent",
        /// The person deleted it here; the team server's copy is being deleted.
        Withdrawing = "withdrawing", "Deleting on the team server",
        /// The team server answered the delete: deleted, or it never had it.
        Withdrawn = "withdrawn", "Deleted on the team server",
    }
}

closed_list! {
    /// Why a waiting checkpoint was not sent.
    pub enum UploadSkip("upload_skip") {
        /// A newer checkpoint of the same session was sent: the server keeps the newest ones.
        Superseded = "superseded", "A newer checkpoint was sent",
        /// The repository's setting is `off`: the team stores no checkpoint.
        Off = "off", "This repository stores no checkpoints",
    }
}

/// A move of a checkpoint's upload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UploadMove {
    /// The server committed it: `stored`.
    Stored,
    /// The server refused it with a 4xx (`session_over`, `id_reused`, `not_allowed`).
    Refused,
    /// Not sent, for this reason.
    Skip(UploadSkip),
    /// The person deleted it on this machine (`rondun checkpoint delete`): whatever may be
    /// on the team server goes too. One still waiting may be in flight, so it is deleted there
    /// as well; the server answers "not found" if it never arrived.
    Withdraw,
    /// The team server answered the delete ([`withdraw_settles`]).
    Withdrawn,
}

/// The one function that moves a checkpoint's upload: `waiting → sent | refused | skipped`,
/// and, when the person deletes it, `waiting | sent → withdrawing → withdrawn`.
/// Repeating the move that settled it changes nothing, so a pass that crashed after the server
/// answered converges.
pub fn checkpoint_upload_step(
    from: CheckpointUpload,
    mv: UploadMove,
) -> Result<CheckpointUpload, Refusal> {
    use CheckpointUpload as U;
    match (from, mv) {
        (U::Waiting, UploadMove::Stored) | (U::Sent, UploadMove::Stored) => Ok(U::Sent),
        (U::Waiting, UploadMove::Refused) | (U::Refused, UploadMove::Refused) => Ok(U::Refused),
        (U::Waiting | U::Skipped, UploadMove::Skip(_)) => Ok(U::Skipped),
        (U::Waiting | U::Sent | U::Withdrawing, UploadMove::Withdraw) => Ok(U::Withdrawing),
        // Nothing of it is on the server: deleting here is all.
        (U::Refused | U::Skipped | U::Withdrawn, UploadMove::Withdraw) => Ok(from),
        (U::Withdrawing | U::Withdrawn, UploadMove::Withdrawn) => Ok(U::Withdrawn),
        _ => refuse(Code::WrongState),
    }
}

/// What the upload pass does with one session's readable checkpoints on a machine.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UploadPlan {
    /// The checkpoint to send now.
    pub send: Option<i64>,
    /// Waiting checkpoints that will never be sent: a newer one is sent or to be sent.
    pub superseded: Vec<i64>,
}

/// Per session: the newest checkpoint is the only one sent. Every older one still waiting is
/// skipped, and so is everything older than the newest one already sent, refused or skipped.
/// So the server gets the session's checkpoints in order, never an older one after a newer
/// one, and what it keeps ([`kept`]: three newer code ones end an older one) is the newest the
/// machine saved.
/// Each entry is `(seq, upload)`.
pub fn upload_plan(list: &[(i64, CheckpointUpload)]) -> UploadPlan {
    let Some(&(newest, newest_upload)) = list.iter().max_by_key(|(seq, _)| *seq) else {
        return UploadPlan::default();
    };
    let mut superseded: Vec<i64> = list
        .iter()
        .filter(|(seq, u)| *seq < newest && *u == CheckpointUpload::Waiting)
        .map(|(seq, _)| *seq)
        .collect();
    superseded.sort_unstable();
    UploadPlan {
        send: (newest_upload == CheckpointUpload::Waiting).then_some(newest),
        superseded,
    }
}

/// Whether a refusal of an upload settles it as `refused`. Not a member, signed out, update
/// required and cloud ended don't: the sending loop handles them, and the upload is tried again
/// afterwards.
pub fn upload_refusal_settles(code: Code) -> bool {
    !matches!(
        code,
        Code::NotMember | Code::SignedOut | Code::UpdateRequired | Code::CloudEnded
    )
}

/// Whether the team server's answer to deleting a checkpoint ends the withdrawal. Deleted, not
/// found (it never arrived) and wrong state (still uploading: never readable, abandoned later)
/// all end it, as does any other refusal; not a member, signed out and update required wait for
/// the machine to be fixed, and no answer is tried again.
pub fn withdraw_settles(code: Code) -> bool {
    upload_refusal_settles(code)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ClosedList;
    use CheckpointState as S;

    #[test]
    fn begin_is_idempotent_by_manifest() {
        let closed = BeginSession::Closed {
            carried: false,
            has_checkpoint: false,
            last_event_at: Millis(0),
            keep: KEEP_AFTER_LAST_EVENT,
            now: Millis(1),
        };
        assert_eq!(begin(BeginSession::Open, None), Ok(BeginOutcome::Created));
        assert_eq!(begin(closed, None).unwrap_err().code, Code::SessionOver);
        let same = Existing {
            state: S::Uploading,
            same_manifest: true,
        };
        assert_eq!(
            begin(BeginSession::Open, Some(same)),
            Ok(BeginOutcome::Same)
        );
        assert_eq!(begin(closed, Some(same)), Ok(BeginOutcome::Same));
        let other = Existing {
            state: S::Stored,
            same_manifest: false,
        };
        assert_eq!(
            begin(BeginSession::Open, Some(other)).unwrap_err().code,
            Code::IdReused
        );
    }

    #[test]
    fn a_session_a_join_carried_closed_stores_one_checkpoint_in_its_keep_time() {
        let carried = |has_checkpoint, keep, now| BeginSession::Closed {
            carried: true,
            has_checkpoint,
            last_event_at: Millis::days(100),
            keep,
            now,
        };
        let k = KEEP_AFTER_LAST_EVENT;
        assert_eq!(
            begin(carried(false, k, Millis::days(129)), None),
            Ok(BeginOutcome::Created)
        );
        // A second one, or past the keep time (30 days, or the repository's shorter keep).
        for session in [
            carried(true, k, Millis::days(101)),
            carried(false, k, Millis::days(130)),
            carried(false, Millis::days(7), Millis::days(107)),
        ] {
            assert_eq!(
                begin(session, None).unwrap_err().code,
                Code::SessionOver,
                "{session:?}"
            );
        }
        assert_eq!(
            begin(carried(false, Millis::days(7), Millis::days(106)), None),
            Ok(BeginOutcome::Created)
        );
    }

    #[test]
    fn the_key_lives_only_while_readable_or_uploading() {
        for s in S::ALL {
            assert_eq!(s.holds_key(), matches!(s, S::Uploading | S::Stored));
        }
        assert_eq!(
            checkpoint_step(S::Stored, CheckpointMove::Delete),
            Ok(S::Deleting)
        );
        assert!(
            !checkpoint_step(S::Stored, CheckpointMove::Delete)
                .unwrap()
                .holds_key()
        );
    }

    #[test]
    fn moves_follow_the_table() {
        assert_eq!(
            checkpoint_step(
                S::Uploading,
                CheckpointMove::Commit {
                    files_present: true
                }
            ),
            Ok(S::Stored)
        );
        assert!(
            checkpoint_step(
                S::Uploading,
                CheckpointMove::Commit {
                    files_present: false
                }
            )
            .is_err()
        );
        let early = CheckpointMove::Abandon {
            begun_at: Millis(0),
            now: Millis::minutes(59),
        };
        assert!(checkpoint_step(S::Uploading, early).is_err());
        let late = CheckpointMove::Abandon {
            begun_at: Millis(0),
            now: Millis::HOUR,
        };
        assert_eq!(checkpoint_step(S::Uploading, late), Ok(S::Abandoned));
        assert!(checkpoint_step(S::Stored, late).is_err());
        assert_eq!(
            checkpoint_step(S::Deleting, CheckpointMove::Purged),
            Ok(S::Deleted)
        );
        assert!(checkpoint_step(S::Abandoned, CheckpointMove::Delete).is_err());
    }

    fn facts() -> KeepFacts {
        KeepFacts {
            mode: CheckpointMode::Code,
            created_at: Millis::days(100),
            session_last_event_at: Millis::days(101),
            item_done_at: None,
            third_newer_stored_at: None,
            keep: KEEP_AFTER_LAST_EVENT,
            code_cut_at: None,
            conversation_cut_at: None,
            saver_left_at: None,
        }
    }

    #[test]
    fn kept_until_the_earliest_limit() {
        let f = facts();
        assert_eq!(kept(&f).until, Millis::days(131));
        assert_eq!(kept(&f).conversation_until, None);
        // A later event moves it on, up to 90 days after it began.
        let busy = KeepFacts {
            session_last_event_at: Millis::days(170),
            ..f
        };
        assert_eq!(kept(&busy).until, Millis::days(190));
        // An admin's shorter setting.
        let short = KeepFacts {
            keep: Millis::days(7),
            ..f
        };
        assert_eq!(kept(&short).until, Millis::days(108));
        // Done: 14 days, or the shorter setting.
        let done = KeepFacts {
            item_done_at: Some(Millis::days(102)),
            ..f
        };
        assert_eq!(kept(&done).until, Millis::days(116));
        assert_eq!(
            kept(&KeepFacts {
                keep: Millis::days(3),
                ..done
            })
            .until,
            Millis::days(104)
        );
        // Three newer ones: gone when the third was stored, for code only.
        let old = KeepFacts {
            third_newer_stored_at: Some(Millis::days(100) + Millis::HOUR),
            ..f
        };
        assert_eq!(kept(&old).until, Millis::days(100) + Millis::HOUR);
        let talk = KeepFacts {
            mode: CheckpointMode::Conversation,
            ..old
        };
        assert_eq!(kept(&talk).until, Millis::days(131));
        // Turned off.
        let off = KeepFacts {
            code_cut_at: Some(Millis::days(105)),
            ..f
        };
        assert_eq!(kept(&off).until, Millis::days(105));
    }

    #[test]
    fn the_conversation_goes_first() {
        let f = KeepFacts {
            mode: CheckpointMode::Conversation,
            ..facts()
        };
        assert_eq!(kept(&f).conversation_until, Some(Millis::days(131)));
        let cut = KeepFacts {
            conversation_cut_at: Some(Millis::days(102)),
            ..f
        };
        assert_eq!(kept(&cut).until, Millis::days(131));
        assert_eq!(kept(&cut).conversation_until, Some(Millis::days(102)));
        let left = KeepFacts {
            saver_left_at: Some(Millis::days(110)),
            ..f
        };
        assert_eq!(kept(&left).until, Millis::days(131));
        assert_eq!(kept(&left).conversation_until, Some(Millis::days(117)));
        assert!(kept(&left).conversation_readable(Millis::days(116)));
        assert!(!kept(&left).conversation_readable(Millis::days(117)));
        // Requests go the same way as a conversation, and like code after three newer ones.
        for (a, b) in [(f, cut), (f, left)] {
            let r = |k: KeepFacts| {
                kept(&KeepFacts {
                    mode: CheckpointMode::Requests,
                    ..k
                })
            };
            assert_eq!(r(a), kept(&a));
            assert_eq!(r(b), kept(&b));
        }
        let superseded = KeepFacts {
            mode: CheckpointMode::Requests,
            third_newer_stored_at: Some(Millis::days(100) + Millis::HOUR),
            ..f
        };
        assert_eq!(kept(&superseded).until, Millis::days(100) + Millis::HOUR);
        assert_eq!(
            kept(&superseded).conversation_until,
            Some(Millis::days(100) + Millis::HOUR)
        );
    }

    #[test]
    fn who_reads_a_conversation() {
        use ConversationAccess as A;
        let now = Millis::days(101);
        let talk = kept(&KeepFacts {
            mode: CheckpointMode::Conversation,
            ..facts()
        });
        let m = CheckpointMode::Conversation;
        assert_eq!(
            conversation_access(m, &talk, false, true, false, now),
            A::Included
        );
        assert_eq!(
            conversation_access(m, &talk, false, false, true, now),
            A::Included
        );
        assert_eq!(
            conversation_access(m, &talk, false, false, false, now),
            A::NotYours
        );
        let later = Millis::days(200);
        assert_eq!(
            conversation_access(m, &talk, false, true, false, later),
            A::Deleted
        );
        let code = kept(&facts());
        let c = CheckpointMode::Code;
        assert_eq!(
            conversation_access(c, &code, false, true, false, now),
            A::NotSaved
        );
        assert_eq!(
            conversation_access(c, &code, true, true, false, now),
            A::Deleted
        );
        let asked = kept(&KeepFacts {
            mode: CheckpointMode::Requests,
            ..facts()
        });
        let r = CheckpointMode::Requests;
        assert_eq!(
            conversation_access(r, &asked, false, true, false, now),
            A::Included
        );
        assert_eq!(
            conversation_access(r, &asked, false, false, true, now),
            A::Included
        );
        assert_eq!(
            conversation_access(r, &asked, false, false, false, now),
            A::NotYours
        );
        assert_eq!(
            conversation_access(r, &asked, false, true, false, later),
            A::Deleted
        );
    }

    #[test]
    fn dropping_a_conversation() {
        assert_eq!(
            drop_conversation(S::Stored, CheckpointMode::Conversation),
            Ok(CheckpointMode::Code)
        );
        assert_eq!(
            drop_conversation(S::Stored, CheckpointMode::Code),
            Ok(CheckpointMode::Code)
        );
        assert_eq!(
            drop_conversation(S::Stored, CheckpointMode::Requests),
            Ok(CheckpointMode::Code)
        );
        assert!(drop_conversation(S::Deleting, CheckpointMode::Conversation).is_err());
        assert!(is_conversation_file("conversation.jsonl"));
        assert!(!is_conversation_file("code.bundle"));
    }

    #[test]
    fn each_mode_holds_only_its_own_files() {
        use CheckpointMode as M;
        assert!(is_conversation_file(REQUESTS_FILE));
        for m in M::ALL.iter().copied() {
            assert!(m.may_hold("code.bundle"));
            assert!(m.may_hold("plan.md"));
        }
        assert!(!M::Code.may_hold(REQUESTS_FILE));
        assert!(!M::Code.may_hold("conversation.json"));
        assert!(M::Requests.may_hold(REQUESTS_FILE));
        assert!(!M::Requests.may_hold("conversation.json"));
        assert!(M::Conversation.may_hold(REQUESTS_FILE));
        assert!(M::Conversation.may_hold("conversation.json"));
        assert!(M::Code.holds() < M::Requests.holds());
        assert!(M::Requests.holds() < M::Conversation.holds());
        assert!(!M::Code.has_conversation());
        assert!(M::Requests.has_conversation() && M::Conversation.has_conversation());
    }

    #[test]
    fn a_takeover_uses_the_newest_stored_checkpoint() {
        let now = Millis(1_000);
        let later = Millis(10_000);
        let list = [
            (1, S::Stored, later),
            (2, S::Stored, later),
            (3, S::Uploading, later),
            (4, S::Stored, now),
        ];
        assert_eq!(newest_readable(&list, now), Some(2));
        assert_eq!(newest_readable(&[], now), None);
    }

    #[test]
    fn an_upload_settles_once_and_repeats_converge() {
        use CheckpointUpload as U;
        assert_eq!(
            checkpoint_upload_step(U::Waiting, UploadMove::Stored),
            Ok(U::Sent)
        );
        assert_eq!(
            checkpoint_upload_step(U::Sent, UploadMove::Stored),
            Ok(U::Sent)
        );
        assert_eq!(
            checkpoint_upload_step(U::Waiting, UploadMove::Refused),
            Ok(U::Refused)
        );
        let skip = UploadMove::Skip(UploadSkip::Superseded);
        assert_eq!(checkpoint_upload_step(U::Waiting, skip), Ok(U::Skipped));
        assert_eq!(checkpoint_upload_step(U::Skipped, skip), Ok(U::Skipped));
        for (from, mv) in [
            (U::Sent, UploadMove::Refused),
            (U::Sent, skip),
            (U::Refused, UploadMove::Stored),
            (U::Skipped, UploadMove::Stored),
            (U::Refused, skip),
        ] {
            assert!(checkpoint_upload_step(from, mv).is_err(), "{from:?} {mv:?}");
        }
    }

    #[test]
    fn only_the_newest_checkpoint_of_a_session_is_sent() {
        use CheckpointUpload as U;
        assert_eq!(upload_plan(&[]), UploadPlan::default());
        let plan = upload_plan(&[
            (1, U::Sent),
            (2, U::Waiting),
            (4, U::Waiting),
            (3, U::Waiting),
        ]);
        assert_eq!(plan.send, Some(4));
        assert_eq!(plan.superseded, vec![2, 3]);
        // The newest is already settled: the older waiting ones are never sent after it.
        let plan = upload_plan(&[(1, U::Waiting), (2, U::Sent)]);
        assert_eq!(plan.send, None);
        assert_eq!(plan.superseded, vec![1]);
        let plan = upload_plan(&[(5, U::Refused), (4, U::Waiting)]);
        assert_eq!(
            plan,
            UploadPlan {
                send: None,
                superseded: vec![4]
            }
        );
    }

    #[test]
    fn refusals_that_the_sending_loop_handles_leave_an_upload_waiting() {
        assert!(upload_refusal_settles(Code::SessionOver));
        assert!(upload_refusal_settles(Code::IdReused));
        assert!(!upload_refusal_settles(Code::NotMember));
        assert!(!upload_refusal_settles(Code::SignedOut));
        assert!(!upload_refusal_settles(Code::UpdateRequired));
        assert!(!upload_refusal_settles(Code::CloudEnded));
    }

    #[test]
    fn a_deleted_checkpoint_is_withdrawn_from_the_server_once() {
        use CheckpointUpload as U;
        let w = UploadMove::Withdraw;
        assert_eq!(checkpoint_upload_step(U::Sent, w), Ok(U::Withdrawing));
        assert_eq!(checkpoint_upload_step(U::Waiting, w), Ok(U::Withdrawing));
        assert_eq!(
            checkpoint_upload_step(U::Withdrawing, w),
            Ok(U::Withdrawing)
        );
        assert_eq!(checkpoint_upload_step(U::Skipped, w), Ok(U::Skipped));
        assert_eq!(checkpoint_upload_step(U::Refused, w), Ok(U::Refused));
        let done = UploadMove::Withdrawn;
        assert_eq!(
            checkpoint_upload_step(U::Withdrawing, done),
            Ok(U::Withdrawn)
        );
        assert_eq!(checkpoint_upload_step(U::Withdrawn, done), Ok(U::Withdrawn));
        assert!(checkpoint_upload_step(U::Sent, done).is_err());
        // A withdrawn one is never sent again.
        assert!(checkpoint_upload_step(U::Withdrawing, UploadMove::Stored).is_err());
        assert!(withdraw_settles(Code::NotFound));
        assert!(!withdraw_settles(Code::SignedOut));
    }
}
