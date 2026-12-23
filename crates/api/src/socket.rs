//! The local core's socket (`~/.rondun/run/core.sock`, a named pipe on Windows): the same
//! paths and JSON as the server, one JSON object per line.
//!
//! The client sends a [`Hello`] first, then requests. The core answers each request with its
//! `id`, and pushes live feed events as they happen. Answers come as they are ready, not in the
//! order of the requests; the client's writes are done in the order it asked for them. A client
//! drops an answer whose `id` is older than its newest request for the same screen (the
//! generation guard lives in the client).

use crate::common::Time;
use crate::feed::FeedEvent;
use crate::routes::Method;
use crate::version::{Compat, Version};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The first line a client sends.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Hello {
    pub client_version: Version,
    /// `desktop` (the desktop app; `app` from its tests), `ide` or `command`.
    pub client: String,
}

/// The core's answer to [`Hello`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HelloAnswer {
    pub core_version: Version,
    /// `false`: the client is too old for this core, and must update.
    pub compatible: bool,
    pub server_time: Time,
}

impl HelloAnswer {
    pub fn new(core_version: Version, compat: Compat, server_time: Time) -> HelloAnswer {
        HelloAnswer {
            core_version,
            compatible: compat == Compat::Compatible,
            server_time,
        }
    }
}

/// A request over the socket: a path of [`crate::routes::ROUTES`] and its JSON body.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SocketRequest {
    /// Grows with each request of this connection.
    pub id: u64,
    pub method: Method,
    /// The filled path, with its query string, such as `/v0/teams/local/repositories/r1/board`.
    pub path: String,
    pub body: Option<serde_json::Value>,
}

/// What the core sends: an answer to a request, or a live feed event.
///
/// The three `me_*` messages are the person's live feed (`crate::me_feed`) as the core hears it.
/// The core sends them only to the desktop app (`Hello.client` is `desktop` or `app`), and holds the stream to
/// the server open only while one is connected. A client that doesn't know a message skips it,
/// and a core older than these never sends them: the app then polls as it did before.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SocketMessage {
    Answer(SocketAnswer),
    /// The write with this `id` takes longer than a moment (a big file is copied, git works, the
    /// team server doesn't answer, or the system asks the person first whether rondun may read a
    /// folder). It goes on, its answer still comes, and the client's next write may begin before
    /// it.
    Working {
        id: u64,
    },
    Event(SocketEvent),
    /// Something changed for a project on this machine: reload its files.
    Files(crate::project::FilesEvent),
    /// The person's stream is open: its `ready` came, or the app connected while it was. The
    /// app reads the account again, and the people of a team it shows, and polls only every
    /// `crate::me_feed::POLL_WHILE_LIVE_MS`.
    MeReady,
    /// Something about this team changed for the person (a `team` event of the stream): the
    /// app reads the account again, and the team's people if it shows them.
    MeTeam(crate::me_feed::MeFeedEvent),
    /// The stream ended, or can't be opened now (signed out, refused, an older server, no
    /// network): the app polls as before until the next [`SocketMessage::MeReady`].
    MeDown,
}

/// The answer to one request: its HTTP status and the same JSON the server would send.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SocketAnswer {
    pub id: u64,
    pub status: u16,
    pub body: serde_json::Value,
}

/// A live feed event of one repository.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SocketEvent {
    pub repository: crate::common::RepositoryId,
    pub event: FeedEvent,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_are_tagged_by_type() {
        let m = SocketMessage::Answer(SocketAnswer {
            id: 3,
            status: 200,
            body: serde_json::json!({}),
        });
        let line = serde_json::to_string(&m).unwrap();
        assert_eq!(line, r#"{"type":"answer","id":3,"status":200,"body":{}}"#);
        assert_eq!(serde_json::from_str::<SocketMessage>(&line).unwrap(), m);
        let f = SocketMessage::Files(crate::project::FilesEvent {
            project: crate::common::ProjectId::new("p1"),
        });
        let line = serde_json::to_string(&f).unwrap();
        assert_eq!(line, r#"{"type":"files","project":"p1"}"#);
        assert_eq!(serde_json::from_str::<SocketMessage>(&line).unwrap(), f);
        for (m, want) in [
            (
                SocketMessage::Working { id: 4 },
                r#"{"type":"working","id":4}"#,
            ),
            (SocketMessage::MeReady, r#"{"type":"me_ready"}"#),
            (SocketMessage::MeDown, r#"{"type":"me_down"}"#),
            (
                SocketMessage::MeTeam(crate::me_feed::MeFeedEvent {
                    team: crate::common::TeamId::new("t1"),
                }),
                r#"{"type":"me_team","team":"t1"}"#,
            ),
        ] {
            let line = serde_json::to_string(&m).unwrap();
            assert_eq!(line, want);
            assert_eq!(serde_json::from_str::<SocketMessage>(&line).unwrap(), m);
        }
    }
}
