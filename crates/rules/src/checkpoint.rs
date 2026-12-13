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
}
