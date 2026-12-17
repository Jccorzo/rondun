//! Ids, time and versions: the small types every request and answer uses.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::fmt;

macro_rules! ids {
    ($( $(#[$meta:meta])* $name:ident ),+ $(,)?) => {$(
        $(#[$meta])*
        #[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
        #[serde(transparent)]
        pub struct $name(pub String);

        impl $name {
            pub fn new(s: impl Into<String>) -> Self {
                Self(s.into())
            }
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    )+};
}

ids! {
    /// A team's id (a UUID). A repository whose home is this machine uses [`LOCAL_TEAM`].
    TeamId,
    /// A repository's id (a UUID, made by the machine).
    RepositoryId,
    /// A session's id (a UUID, made by the machine).
    SessionId,
    /// A session's short handle, such as `s_7f3k`, that the briefing gives an agent for MCP
    /// tools. Not a secret.
    SessionHandle,
    /// A work item's id (a UUID).
    ItemId,
    /// A claim's id (a UUID, made by the claiming machine).
    ClaimId,
    /// A takeover's id (a UUID).
    TakeoverId,
    StopId,
    LaunchId,
    /// A message's id (a UUID).
    MessageId,
    /// A note's id (a UUID).
    NoteId,
    /// A handoff's id (a UUID).
    HandoffId,
    /// A machine's id (a UUID, made by the machine itself).
    MachineId,
    /// A person's id (a UUID).
    UserId,
    /// An invitation's id (a UUID).
    InvitationId,
    /// An email code's id (a UUID, made by the server): the link's `<id>` in
    /// `/sign-in/email#<id>.<secret>`.
    EmailCodeId,
    /// A cloud key's id (a UUID, made by the browser that creates it).
    CloudKeyId,
    /// An outbox change's id (a UUID): a resend carries the same id and gets the same answer.
    ChangeId,
    /// A project's id (a UUID, made by whoever proposes the project).
    ProjectId,
    /// A project file's id (a UUID, made by the machine or browser that creates the file).
    ProjectFileId,
    /// One attempt to save a project file (a UUID, made by the caller): a retry sends the same id
    /// and gets the same answer.
    FileWriteId,
    /// A Claude connector grant's id (a UUID, made by the server).
    ConnectorGrantId,
    /// A shortcut's id (a UUID, made by the person's browser, app or command).
    ShortcutId,
    /// A move's id (a UUID, made by the person's machine or browser that asks for it): a retry
    /// sends the same id and gets the same answer.
    MoveId,
}

/// The team segment of local paths: the local core answers for repositories whose home is this
/// machine under `/v0/teams/local/…`.
pub const LOCAL_TEAM: &str = "local";

/// Whether `s` is a UUID in its usual text form (8-4-4-4-12 hexadecimal digits).
pub fn is_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => *c == b'-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// A moment, as whole milliseconds since 1970-01-01T00:00:00Z, from the answering side's one
/// clock. Countdowns use the answer's `server_time`, never the reader's clock.
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
    JsonSchema,
)]
#[serde(transparent)]
pub struct Time(pub i64);

impl From<rules::Millis> for Time {
    fn from(m: rules::Millis) -> Time {
        Time(m.0)
    }
}

impl From<Time> for rules::Millis {
    fn from(t: Time) -> rules::Millis {
        rules::Millis(t.0)
    }
}

/// A person, as answers name them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PersonRef {
    pub id: UserId,
    pub name: String,
}

/// A machine, as answers name it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MachineRef {
    pub id: MachineId,
    pub name: String,
}
