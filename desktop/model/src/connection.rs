//! The link to the local core, as the model sees it. The link sets it; screens read it.

use rules::Millis;

/// The state of the connection to the core.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum Connection {
    /// Trying to reach the core; nothing shown yet.
    #[default]
    Connecting,
    /// The core answered our hello.
    Connected { core_version: String, since: Millis },
    /// The core was reached before and is not now. Data stays, dimmed; writes are off.
    Lost { since: Millis },
    /// The core says this app is too old for it.
    TooOld { core_version: String },
}

impl Connection {
    /// Whether buttons that write are on.
    pub fn may_write(&self) -> bool {
        matches!(self, Connection::Connected { .. })
    }

    /// The banner, if any: what is wrong and what still works.
    pub fn banner(&self, offset: crate::clock::Offset) -> Option<String> {
        match self {
            Connection::Connecting | Connection::Connected { .. } => None,
            Connection::Lost { since } => Some(format!(
                "Can't reach agent-sync's background process since {}. Your agents keep working and their hooks keep saving. This is how things were at {}.",
                crate::clock::hh_mm(*since, offset),
                crate::clock::hh_mm(*since, offset),
            )),
            Connection::TooOld { core_version } => Some(format!(
                "This app is older than agent-sync {core_version} on this computer. Update the app."
            )),
        }
    }
}
