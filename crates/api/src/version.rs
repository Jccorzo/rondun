//! Client and server versions (plan 01, decision 19; 06, section 1.3).
//!
//! The server doesn't keep old clients working: it states the lowest client version it
//! accepts, and refuses an older one with 426 and one sentence, "update agent-sync". Every
//! request carries the client's version in [`VERSION_HEADER`] (the socket: in its hello).

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::borrow::Cow;
use std::fmt;

/// The HTTP header with the client's version, on every request to the server.
pub const VERSION_HEADER: &str = "agent-sync-version";

/// The HTTP header that says for whom a machine's request is made: `agent` (a hook or an MCP
/// tool) or `app` (the desktop app). Without it, a machine token's request is the command's, typed
/// by a person. The local core sends it for hook and MCP traffic, so an agent can't act as its
/// person (for example, offer a takeover of a live claim).
pub const SURFACE_HEADER: &str = "agent-sync-surface";

/// The value of [`SURFACE_HEADER`] for a surface, or `None` when the header is left out
/// (`command`) or never sent (`browser`, which uses the cookie).
pub fn surface_header_value(surface: rules::actions::Surface) -> Option<&'static str> {
    use rules::actions::Surface;
    match surface {
        Surface::Agent => Some("agent"),
        Surface::App => Some("app"),
        Surface::Command | Surface::Browser => None,
    }
}

/// The surface of a machine token's request, from its [`SURFACE_HEADER`]. Missing or unknown
/// values read as `command`; `browser` can't be claimed with a header.
pub fn surface_from_header(value: Option<&str>) -> rules::actions::Surface {
    use rules::actions::Surface;
    match value {
        Some("agent") => Surface::Agent,
        Some("app") => Surface::App,
        _ => Surface::Command,
    }
}

/// This build's version: the workspace's, which the command, the core and the app share.
pub const THIS_VERSION: &str = env!("CARGO_PKG_VERSION");

/// A release version, `major.minor.patch`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl Version {
    pub const fn new(major: u32, minor: u32, patch: u32) -> Version {
        Version {
            major,
            minor,
            patch,
        }
    }

    /// Reads `1.2.3`. A pre-release or build suffix (`-rc.1`, `+abc`) is ignored.
    pub fn parse(s: &str) -> Option<Version> {
        let core = s.split(['-', '+']).next()?;
        let mut parts = core.split('.').map(|p| p.parse::<u32>().ok());
        let v = Version::new(parts.next()??, parts.next()??, parts.next()??);
        if parts.next().is_some() {
            None
        } else {
            Some(v)
        }
    }

    /// This build's version.
    pub fn this() -> Version {
        Version::parse(THIS_VERSION).expect("the workspace version is major.minor.patch")
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

impl Serialize for Version {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Version {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Version::parse(&s)
            .ok_or_else(|| serde::de::Error::custom(format!("`{s}` is not a version")))
    }
}

impl JsonSchema for Version {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("Version")
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({ "type": "string", "pattern": "^[0-9]+\\.[0-9]+\\.[0-9]+" })
    }
}

/// Whether a client and a server can talk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compat {
    Compatible,
    /// The client is older than the server accepts: it says "update agent-sync" and stops
    /// sending. The server answers 426 with its [`crate::views::VersionView`].
    ClientTooOld {
        minimum: Version,
    },
    /// The server is older than this client needs.
    ServerTooOld {
        minimum: Version,
    },
}

/// The one compatibility check both sides call.
pub fn compat(
    client: Version,
    server_minimum_client: Version,
    server: Version,
    client_minimum_server: Version,
) -> Compat {
    if client < server_minimum_client {
        Compat::ClientTooOld {
            minimum: server_minimum_client,
        }
    } else if server < client_minimum_server {
        Compat::ServerTooOld {
            minimum: client_minimum_server,
        }
    } else {
        Compat::Compatible
    }
}

/// The oldest server this client works with.
pub const MINIMUM_SERVER: Version = Version::new(0, 1, 0);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_surface_header_round_trips_and_never_says_browser() {
        use rules::ClosedList;
        use rules::actions::Surface;
        for &s in Surface::ALL {
            let sent = surface_header_value(s);
            if let Some(v) = sent {
                assert_eq!(v, s.as_str());
                assert_eq!(surface_from_header(Some(v)), s);
            }
        }
        assert_eq!(surface_from_header(Some("browser")), Surface::Command);
        assert_eq!(surface_from_header(None), Surface::Command);
    }

    #[test]
    fn versions_compare_by_number() {
        assert_eq!(Version::parse("1.10.0"), Some(Version::new(1, 10, 0)));
        assert_eq!(Version::parse("1.2.3-rc.1"), Some(Version::new(1, 2, 3)));
        assert_eq!(Version::parse("1.2"), None);
        assert_eq!(Version::parse("1.2.3.4"), None);
        assert!(Version::new(1, 10, 0) > Version::new(1, 9, 9));
        assert_eq!(Version::this().to_string(), THIS_VERSION);
    }

    #[test]
    fn an_old_client_is_told_to_update() {
        let v = Version::new;
        assert_eq!(
            compat(v(0, 2, 0), v(0, 3, 0), v(0, 5, 0), v(0, 1, 0)),
            Compat::ClientTooOld {
                minimum: v(0, 3, 0)
            }
        );
        assert_eq!(
            compat(v(0, 3, 0), v(0, 3, 0), v(0, 5, 0), v(0, 1, 0)),
            Compat::Compatible
        );
        assert_eq!(
            compat(v(0, 9, 0), v(0, 3, 0), v(0, 5, 0), v(0, 6, 0)),
            Compat::ServerTooOld {
                minimum: v(0, 6, 0)
            }
        );
    }
}
