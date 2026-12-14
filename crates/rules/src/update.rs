//! An update of a program: the desktop app's updater and `rondun update` take the same
//! steps (plan 01, "Start, update, uninstall"; desktop/experience.md, 12.1).
//!
//! One run is one [`Update`], moved only by [`update_step`]. Every step runs under the program
//! folder's update lock (`platform::ProgramUpdate`), and what a crash leaves on disk is finished
//! at the next start (`platform::finish_update`):
//!
//! | State | On disk | After a crash |
//! |---|---|---|
//! | `Checking` | nothing | nothing to do |
//! | `Downloading`, `Downloaded` | a part file beside the program, never trusted | deleted |
//! | `Verified` | the checked file under its fixed name, and a stamp keyed by its version | moved in |
//! | `Replaced` | the new program in place | nothing to do |
//!
//! Only a download whose SHA-256 and ed25519 signature both match the signed list, and whose
//! version (the app's Info.plist) is the listed one, reaches `Verified`. One run may put two
//! programs in place from the same version, the command and the app: each step is taken for
//! both before the run moves on. `Replaced` means the program's file is the new one; a screen says "updated" only
//! when the new version starts and reports its version, which is a new process and not a state
//! here. The copy of the database is taken by the store, under its write lock, when a newer
//! program first opens it and before it migrates (`store`, "copies").

use crate::refusal::{Code, Refusal, refuse};

/// Why an update failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateFailure {
    /// The list of versions couldn't be read, or its signature didn't check. Nothing was
    /// downloaded.
    List(String),
    /// The download didn't arrive whole.
    Download(String),
    /// The download's SHA-256 isn't the one in the signed list. It was deleted.
    Hash,
    /// The download's ed25519 signature isn't ours. It was deleted.
    Signature,
    /// The download is signed and whole, but says it is another version than the list names
    /// (the app's Info.plist). It was deleted.
    Version { expected: String, found: String },
    /// Putting the checked file in place failed.
    Install(String),
}

/// One run of the updater.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum Update {
    #[default]
    Idle,
    /// Another process holds the update lock: it is updating, or finishing an update. Nothing
    /// was asked or changed.
    Busy,
    /// Reading the signed list of versions.
    Checking,
    /// The list names a newer version; its bytes are being written to a part file.
    Downloading {
        version: String,
    },
    /// The bytes are in the part file, not yet checked.
    Downloaded {
        version: String,
    },
    /// Checked, and placed beside the program with its stamp: from here a crash ends with the
    /// new version in place.
    Verified {
        version: String,
    },
    /// The program's file is the new version.
    Replaced {
        version: String,
    },
    Failed(UpdateFailure),
}

/// A move of the updater.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateMove {
    /// Start, with the update lock taken (`lock_taken`) or held by another process.
    Check {
        lock_taken: bool,
    },
    /// The signed list was read: a newer version, or none.
    Listed(Option<String>),
    /// The whole download is in the part file.
    Downloaded,
    /// The part file was checked against the signed list, and the version it says it is against
    /// the list's (`version`: `Err(found)` when it differs). Placed only when all three match.
    Checked {
        hash_ok: bool,
        signature_ok: bool,
        version: Result<(), String>,
    },
    /// The new program was moved in.
    Swapped,
    Fail(UpdateFailure),
}

/// The one function that moves an update.
pub fn update_step(from: &Update, mv: UpdateMove) -> Result<Update, Refusal> {
    use Update as U;
    use UpdateMove as M;
    Ok(match (from, mv) {
        (U::Idle | U::Failed(_) | U::Replaced { .. } | U::Busy, M::Check { lock_taken }) => {
            if lock_taken {
                U::Checking
            } else {
                U::Busy
            }
        }
        (U::Checking, M::Listed(None)) => U::Idle,
        (U::Checking, M::Listed(Some(version))) => U::Downloading { version },
        (U::Downloading { version }, M::Downloaded) => U::Downloaded {
            version: version.clone(),
        },
        (
            U::Downloaded { version },
            M::Checked {
                hash_ok,
                signature_ok,
                version: says,
            },
        ) => match (hash_ok, signature_ok, says) {
            (true, true, Ok(())) => U::Verified {
                version: version.clone(),
            },
            (false, _, _) => U::Failed(UpdateFailure::Hash),
            (true, false, _) => U::Failed(UpdateFailure::Signature),
            (true, true, Err(found)) => U::Failed(UpdateFailure::Version {
                expected: version.clone(),
                found,
            }),
        },
        (U::Verified { version }, M::Swapped) => U::Replaced {
            version: version.clone(),
        },
        (
            U::Checking | U::Downloading { .. } | U::Downloaded { .. } | U::Verified { .. },
            M::Fail(f),
        ) => U::Failed(f),
        _ => return refuse(Code::WrongState),
    })
}

impl Update {
    /// Whether the run has ended.
    pub fn is_done(&self) -> bool {
        matches!(
            self,
            Update::Idle | Update::Busy | Update::Replaced { .. } | Update::Failed(_)
        )
    }

    /// The sentence a person sees for this state, the same in the app and the command.
    /// `current` is the running program's version.
    pub fn says(&self, current: &str) -> String {
        match self {
            Update::Idle => format!("rondun {current} is the newest version."),
            Update::Busy => "Another update is running. Try again when it ends.".into(),
            Update::Checking => "Looking for a newer version…".into(),
            Update::Downloading { version } => format!("Downloading rondun {version}…"),
            Update::Downloaded { version } => format!("Checking rondun {version}…"),
            Update::Verified { version } => format!("Putting rondun {version} in place…"),
            Update::Replaced { version } => format!(
                "rondun {version} is in place. Programs that run now keep {current} until they start again."
            ),
            Update::Failed(f) => match f {
                UpdateFailure::List(why) => format!("Couldn't read the list of versions: {why}"),
                UpdateFailure::Download(why) => format!("The download failed: {why}"),
                UpdateFailure::Hash => {
                    "The download isn't the file we published (its SHA-256 differs). It was deleted; nothing changed.".into()
                }
                UpdateFailure::Signature => {
                    "The download isn't signed with our key. It was deleted; nothing changed.".into()
                }
                UpdateFailure::Version { expected, found } => format!(
                    "The download says it is rondun {found}, not {expected}. It was deleted; nothing changed."
                ),
                UpdateFailure::Install(why) => format!("Couldn't put the new version in place: {why}"),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(moves: Vec<UpdateMove>) -> Result<Update, Refusal> {
        let mut u = Update::Idle;
        for mv in moves {
            u = update_step(&u, mv)?;
        }
        Ok(u)
    }

    fn to_downloaded() -> Vec<UpdateMove> {
        vec![
            UpdateMove::Check { lock_taken: true },
            UpdateMove::Listed(Some("0.2.0".into())),
            UpdateMove::Downloaded,
        ]
    }

    #[test]
    fn only_a_checked_download_is_put_in_place() {
        let mut good = to_downloaded();
        good.extend([
            UpdateMove::Checked {
                hash_ok: true,
                signature_ok: true,
                version: Ok(()),
            },
            UpdateMove::Swapped,
        ]);
        assert_eq!(
            run(good).unwrap(),
            Update::Replaced {
                version: "0.2.0".into()
            }
        );
        for (hash_ok, signature_ok, failure) in [
            (false, true, UpdateFailure::Hash),
            (false, false, UpdateFailure::Hash),
            (true, false, UpdateFailure::Signature),
        ] {
            let mut bad = to_downloaded();
            bad.push(UpdateMove::Checked {
                hash_ok,
                signature_ok,
                version: Ok(()),
            });
            let end = run(bad.clone()).unwrap();
            assert_eq!(end, Update::Failed(failure));
            bad.push(UpdateMove::Swapped);
            assert!(run(bad).is_err(), "a failed check is never swapped in");
        }
        // Not downloaded yet, or not checked: no swap.
        assert!(
            run(vec![
                UpdateMove::Check { lock_taken: true },
                UpdateMove::Listed(Some("0.2.0".into())),
                UpdateMove::Swapped
            ])
            .is_err()
        );
        let mut unchecked = to_downloaded();
        unchecked.push(UpdateMove::Swapped);
        assert!(run(unchecked).is_err());
    }

    #[test]
    fn a_download_that_says_another_version_is_never_put_in_place() {
        let mut bad = to_downloaded();
        bad.push(UpdateMove::Checked {
            hash_ok: true,
            signature_ok: true,
            version: Err("0.1.9".into()),
        });
        let end = run(bad.clone()).unwrap();
        assert_eq!(
            end,
            Update::Failed(UpdateFailure::Version {
                expected: "0.2.0".into(),
                found: "0.1.9".into()
            })
        );
        assert_eq!(
            end.says("0.1.0"),
            "The download says it is rondun 0.1.9, not 0.2.0. It was deleted; nothing changed."
        );
        bad.push(UpdateMove::Swapped);
        assert!(run(bad).is_err(), "a refused version is never swapped in");
        // A bad hash is reported as the hash, whatever the version says.
        let mut both = to_downloaded();
        both.push(UpdateMove::Checked {
            hash_ok: false,
            signature_ok: true,
            version: Err("0.1.9".into()),
        });
        assert_eq!(run(both).unwrap(), Update::Failed(UpdateFailure::Hash));
    }

    #[test]
    fn a_held_lock_ends_the_run_before_any_request() {
        let end = run(vec![UpdateMove::Check { lock_taken: false }]).unwrap();
        assert_eq!(end, Update::Busy);
        assert!(end.is_done());
        assert!(update_step(&end, UpdateMove::Listed(None)).is_err());
    }

    #[test]
    fn nothing_newer_is_idle_again() {
        let end = run(vec![
            UpdateMove::Check { lock_taken: true },
            UpdateMove::Listed(None),
        ])
        .unwrap();
        assert_eq!(end, Update::Idle);
        assert_eq!(end.says("0.1.0"), "rondun 0.1.0 is the newest version.");
    }
}
