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
    /// What one checkpoint holds.
    pub enum CheckpointMode("checkpoint_mode") {
        Code = "code", "Code",
        Conversation = "conversation", "Code and conversation",
    }
}

/// The largest facts document, in bytes (`octet_length(facts::text) <= 65536`).
pub const FACTS_MAX_BYTES: usize = 65_536;
/// An upload that hasn't finished after this long is abandoned by the sweep.
pub const ABANDON_AFTER: Millis = Millis::HOUR;
/// On a machine: checkpoints older than this are deleted first (plan 01, 2 "Storage").
pub const LOCAL_KEEP: Millis = Millis::days(14);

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

/// The guard for beginning a checkpoint: an open session; at the same `(session, seq)` the same
/// manifest gives the same answer and another manifest gets 409 `id_reused`.
pub fn begin(session_may_write: bool, existing: Option<Existing>) -> Result<BeginOutcome, Refusal> {
    match existing {
        Some(Existing {
            same_manifest: false,
            ..
        }) => refuse(Code::IdReused),
        Some(Existing {
            same_manifest: true,
            ..
        }) => Ok(BeginOutcome::Same),
        None if !session_may_write => refuse(Code::SessionOver),
        None => Ok(BeginOutcome::Created),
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

/// How long the team server keeps a checkpoint, counted from its begin. Past it, every reader
/// treats it as gone. The server's retention and the client's uploads both read this.
pub const SERVER_KEEP: Millis = Millis::days(30);
/// The team server keeps the newest this many stored checkpoints of each session; older ones are
/// deleted by its sweep. The client never sends one older than the newest it sent.
pub const SERVER_KEEP_PER_SESSION: usize = 3;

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
    /// The person deleted it on this machine (`agent-sync checkpoint delete`): whatever may be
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
/// one, and what it keeps ([`SERVER_KEEP_PER_SESSION`]) is the newest the machine saved.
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

/// Whether a refusal of an upload settles it as `refused`. Not a member, signed out and update
/// required don't: the sending loop handles them, and the upload is tried again afterwards.
pub fn upload_refusal_settles(code: Code) -> bool {
    !matches!(
        code,
        Code::NotMember | Code::SignedOut | Code::UpdateRequired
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
        assert_eq!(begin(true, None), Ok(BeginOutcome::Created));
        assert_eq!(begin(false, None).unwrap_err().code, Code::SessionOver);
        let same = Existing {
            state: S::Uploading,
            same_manifest: true,
        };
        assert_eq!(begin(true, Some(same)), Ok(BeginOutcome::Same));
        let other = Existing {
            state: S::Stored,
            same_manifest: false,
        };
        assert_eq!(begin(true, Some(other)).unwrap_err().code, Code::IdReused);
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
