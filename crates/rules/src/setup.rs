//! Changes to a tool's settings file: preview, apply, undo (plan 01, 2 "Changing a tool's
//! settings"), and the word that says whether a tool is connected, which is never stored.

use crate::closed_list;
use crate::refusal::{Code, Refusal, refuse};

closed_list! {
    /// A settings change's stored state. At most one `planned` or `applied` row per tool and file.
    pub enum SetupState("setup_state") {
        /// The person pressed Apply on this preview; the file isn't written yet.
        Planned = "planned", "Planned",
        /// Our piece is in the file.
        Applied = "applied", "Applied",
        /// Our piece was removed again.
        Undone = "undone", "Undone",
        /// The file changed before we wrote it; a new preview is shown.
        Dropped = "dropped", "Dropped",
    }
}

/// A move of a settings change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetupMove {
    /// The person pressed Apply. `none → planned`, refused while another change of the same tool
    /// and file is planned or applied.
    Plan { live_change_exists: bool },
    /// The file was read again before writing: its hash is still the one the person previewed,
    /// or not. `planned → applied | dropped`.
    Write { file_unchanged: bool },
    /// Remove exactly our piece. `applied → undone`, only when it is found exactly once.
    Undo { pieces_found: u32 },
    /// Our piece is no longer in the file: the person or the tool took it out, or deleted the
    /// file. `applied → undone`, with nothing to remove; without it, an applied row whose piece
    /// is gone would block every later connect of that file.
    Gone,
    /// After a crash, a `planned` row is settled by looking in the file. `planned → applied |
    /// dropped`.
    Settle { piece_in_file: bool },
}

/// The one function that moves a settings change.
pub fn setup_step(from: Option<SetupState>, mv: SetupMove) -> Result<SetupState, Refusal> {
    match (from, mv) {
        (
            None,
            SetupMove::Plan {
                live_change_exists: false,
            },
        ) => Ok(SetupState::Planned),
        (
            None,
            SetupMove::Plan {
                live_change_exists: true,
            },
        ) => Err(Refusal::with_message(
            Code::WrongState,
            "Another change of this file is already planned or applied.",
        )),
        (
            Some(SetupState::Planned),
            SetupMove::Write {
                file_unchanged: true,
            },
        ) => Ok(SetupState::Applied),
        (
            Some(SetupState::Planned),
            SetupMove::Write {
                file_unchanged: false,
            },
        ) => Ok(SetupState::Dropped),
        (Some(SetupState::Applied), SetupMove::Undo { pieces_found: 1 }) => Ok(SetupState::Undone),
        (Some(SetupState::Applied), SetupMove::Gone) => Ok(SetupState::Undone),
        (Some(SetupState::Applied), SetupMove::Undo { .. }) => Err(Refusal::with_message(
            Code::WrongState,
            "Our piece was edited in the file. Repair it before undoing.",
        )),
        (Some(SetupState::Planned), SetupMove::Settle { piece_in_file }) => Ok(if piece_in_file {
            SetupState::Applied
        } else {
            SetupState::Dropped
        }),
        _ => refuse(Code::WrongState),
    }
}

closed_list! {
    /// Whether a tool is connected (plan 01, 2). Read from the file and from real events each
    /// time; never stored.
    pub enum ConnectionWord("connection_word") {
        NotConnected = "not_connected", "Not connected",
        WaitingFirstEvent = "waiting_first_event", "Waiting for the first event",
        Connected = "connected", "Connected",
        NeedsApproval = "needs_approval", "Needs your approval in the provider",
        Changed = "changed", "Our entry was edited",
        SwitchedOff = "switched_off", "Hooks are switched off in the provider",
    }
}

closed_list! {
    /// Which way a reviewed settings change goes.
    pub enum SetupChange("setup_change") {
        /// Add our piece: "Connect".
        Connect = "connect", "Connect",
        /// Remove exactly our piece: "Disconnect".
        Disconnect = "disconnect", "Disconnect",
    }
}

closed_list! {
    /// One line of a settings change's preview: kept, added or removed.
    pub enum DiffSide("diff_side") {
        Same = "same", "Unchanged",
        Added = "added", "Added",
        Removed = "removed", "Removed",
    }
}

/// What the settings file says about our piece.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PieceInFile {
    Absent,
    /// Exactly the text we added.
    Exact,
    /// Something that is ours but was edited.
    Edited,
}

/// The facts `connection_word` reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConnectionFacts {
    pub piece: PieceInFile,
    /// All hooks are off in the tool, such as `disableAllHooks` in Claude Code.
    pub hooks_switched_off: bool,
    /// The tool asks the person to approve the hook (Codex's `/hooks`), and it isn't approved.
    pub awaiting_approval: bool,
    /// A hook event arrived since the piece was added.
    pub event_since_added: bool,
}

/// Whether a tool is connected, from what the file and the events say now.
pub fn connection_word(f: ConnectionFacts) -> ConnectionWord {
    match f.piece {
        PieceInFile::Absent => ConnectionWord::NotConnected,
        PieceInFile::Edited => ConnectionWord::Changed,
        PieceInFile::Exact if f.hooks_switched_off => ConnectionWord::SwitchedOff,
        PieceInFile::Exact if f.awaiting_approval => ConnectionWord::NeedsApproval,
        PieceInFile::Exact if !f.event_since_added => ConnectionWord::WaitingFirstEvent,
        PieceInFile::Exact => ConnectionWord::Connected,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_needs_the_previewed_file_and_undo_needs_our_exact_piece() {
        let planned = setup_step(
            None,
            SetupMove::Plan {
                live_change_exists: false,
            },
        )
        .unwrap();
        assert_eq!(planned, SetupState::Planned);
        assert_eq!(
            setup_step(
                None,
                SetupMove::Plan {
                    live_change_exists: true
                }
            )
            .unwrap_err()
            .code,
            Code::WrongState
        );
        assert_eq!(
            setup_step(
                Some(planned),
                SetupMove::Write {
                    file_unchanged: false
                }
            ),
            Ok(SetupState::Dropped)
        );
        let applied = setup_step(
            Some(planned),
            SetupMove::Write {
                file_unchanged: true,
            },
        )
        .unwrap();
        assert_eq!(
            setup_step(Some(applied), SetupMove::Undo { pieces_found: 0 })
                .unwrap_err()
                .code,
            Code::WrongState
        );
        assert_eq!(
            setup_step(Some(applied), SetupMove::Undo { pieces_found: 2 })
                .unwrap_err()
                .code,
            Code::WrongState
        );
        assert_eq!(
            setup_step(Some(applied), SetupMove::Undo { pieces_found: 1 }),
            Ok(SetupState::Undone)
        );
        assert_eq!(
            setup_step(
                Some(SetupState::Undone),
                SetupMove::Undo { pieces_found: 1 }
            )
            .unwrap_err()
            .code,
            Code::WrongState
        );
    }

    #[test]
    fn a_piece_someone_else_removed_ends_the_change() {
        assert_eq!(
            setup_step(Some(SetupState::Applied), SetupMove::Gone),
            Ok(SetupState::Undone)
        );
        for from in [None, Some(SetupState::Planned), Some(SetupState::Undone)] {
            assert!(setup_step(from, SetupMove::Gone).is_err());
        }
    }

    #[test]
    fn a_crash_after_planning_is_settled_from_the_file() {
        assert_eq!(
            setup_step(
                Some(SetupState::Planned),
                SetupMove::Settle {
                    piece_in_file: true
                }
            ),
            Ok(SetupState::Applied)
        );
        assert_eq!(
            setup_step(
                Some(SetupState::Planned),
                SetupMove::Settle {
                    piece_in_file: false
                }
            ),
            Ok(SetupState::Dropped)
        );
        assert!(
            setup_step(
                Some(SetupState::Applied),
                SetupMove::Settle {
                    piece_in_file: true
                }
            )
            .is_err()
        );
    }

    #[test]
    fn connection_word_reads_the_file_first() {
        let base = ConnectionFacts {
            piece: PieceInFile::Exact,
            hooks_switched_off: false,
            awaiting_approval: false,
            event_since_added: true,
        };
        assert_eq!(connection_word(base), ConnectionWord::Connected);
        assert_eq!(
            connection_word(ConnectionFacts {
                event_since_added: false,
                ..base
            }),
            ConnectionWord::WaitingFirstEvent
        );
        assert_eq!(
            connection_word(ConnectionFacts {
                awaiting_approval: true,
                ..base
            }),
            ConnectionWord::NeedsApproval
        );
        assert_eq!(
            connection_word(ConnectionFacts {
                hooks_switched_off: true,
                ..base
            }),
            ConnectionWord::SwitchedOff
        );
        assert_eq!(
            connection_word(ConnectionFacts {
                piece: PieceInFile::Edited,
                ..base
            }),
            ConnectionWord::Changed
        );
        assert_eq!(
            connection_word(ConnectionFacts {
                piece: PieceInFile::Absent,
                ..base
            }),
            ConnectionWord::NotConnected
        );
    }
}
