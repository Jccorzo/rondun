//! The one updater's state (desktop/experience.md, 12.1). Only a download whose signature
//! checked reaches `Verified`; the app says "updated" only when the new version starts and
//! reports its version, which is a new process and so not a state here.

/// Why an update failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateFailure {
    /// The list of versions couldn't be read or its signature didn't check.
    List(String),
    Download(String),
    /// The download's ed25519 signature (or the system's own) didn't check. It was deleted.
    Signature,
    /// The system's installer refused or failed.
    Install(String),
}

/// The updater.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum Updater {
    #[default]
    Idle,
    Checking,
    Downloading {
        version: String,
    },
    /// The download's signature checked.
    Verified {
        version: String,
        file: String,
    },
    /// The system's installer has it; the app quits for it.
    HandedOver {
        version: String,
    },
    Failed(UpdateFailure),
}

/// A move of the updater.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateMove {
    Check,
    /// The signed list was read: a newer version, or none.
    Listed(Option<String>),
    Downloaded {
        file: String,
        signature_ok: bool,
    },
    HandOver,
    Fail(UpdateFailure),
}

impl Updater {
    pub fn step(self, mv: UpdateMove) -> Updater {
        use UpdateMove as M;
        use Updater as U;
        match (self, mv) {
            (U::Idle | U::Failed(_), M::Check) => U::Checking,
            (U::Checking, M::Listed(None)) => U::Idle,
            (U::Checking, M::Listed(Some(version))) => U::Downloading { version },
            (
                U::Downloading { version },
                M::Downloaded {
                    file,
                    signature_ok: true,
                },
            ) => U::Verified { version, file },
            (
                U::Downloading { .. },
                M::Downloaded {
                    signature_ok: false,
                    ..
                },
            ) => U::Failed(UpdateFailure::Signature),
            (U::Verified { version, .. }, M::HandOver) => U::HandedOver { version },
            (U::Checking | U::Downloading { .. } | U::Verified { .. }, M::Fail(f)) => U::Failed(f),
            (state, _) => state,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_checked_download_is_handed_over() {
        let u = Updater::Idle
            .step(UpdateMove::Check)
            .step(UpdateMove::Listed(Some("0.2.0".into())));
        let bad = u.clone().step(UpdateMove::Downloaded {
            file: "x".into(),
            signature_ok: false,
        });
        assert_eq!(bad, Updater::Failed(UpdateFailure::Signature));
        assert_eq!(bad.clone().step(UpdateMove::HandOver), bad);
        let good = u.step(UpdateMove::Downloaded {
            file: "x".into(),
            signature_ok: true,
        });
        assert_eq!(
            good.step(UpdateMove::HandOver),
            Updater::HandedOver {
                version: "0.2.0".into()
            }
        );
        assert_eq!(
            Updater::Idle.step(UpdateMove::HandOver),
            Updater::Idle,
            "nothing to hand over"
        );
    }
}
