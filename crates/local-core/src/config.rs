//! Where the team server is, and the machine's token for it.
//!
//! The address is set by `rondun sign-in --server <url>` and kept in `server.json` in the
//! data folder, written whole; `RONDUN_SERVER` overrides it for one process. The token is in
//! the system's secret store under [`crate::signin::TOKEN_SECRET`]. This repository names no
//! server (it is public), so with neither set the machine works alone.

use crate::net::{NetConfig, Server, http_client};
use crate::run::FindServer;
use crate::signin::TOKEN_SECRET;
use platform::Folders;
use platform::secrets::{SecretError, Secrets};
use rules::{Code, Refusal};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;

/// The variable that overrides the server's address.
pub const SERVER_VARIABLE: &str = "RONDUN_SERVER";

/// The file in the data folder that keeps the address.
pub const SERVER_FILE: &str = "server.json";

/// The file in the data folder that says the stored sign-in changed: something new in it each time.
/// Another process does that (`rondun sign-in` and `rondun sign-out`, which the app runs too), and
/// the core can't ask the secret store all the time, because that may ask the person.
pub const SIGN_IN_MARK: &str = "sign-in-changed";

/// What `server.json` holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerFile {
    pub url: String,
}

fn server_file(folders: &Folders) -> PathBuf {
    folders.data().join(SERVER_FILE)
}

/// Where [`SIGN_IN_MARK`] is.
pub fn sign_in_mark(folders: &Folders) -> PathBuf {
    folders.data().join(SIGN_IN_MARK)
}

/// Tells a running core that the sign-in was stored or taken away. Called after that is done, so
/// a core that sees the mark reads what is new. When it can't be written, the core finds out at
/// its next read.
pub fn mark_sign_in_change(folders: &Folders) {
    let _ = platform::replace_private_file(&sign_in_mark(folders), store::new_id().as_bytes());
}

/// Checks an address: `https://…`, or `http://` to this machine (tests and a local server).
pub fn check_url(url: &str) -> Result<String, String> {
    let url = url.trim().trim_end_matches('/');
    let local = ["http://127.0.0.1", "http://localhost", "http://[::1]"]
        .iter()
        .any(|p| {
            url == *p || url.starts_with(&format!("{p}:")) || url.starts_with(&format!("{p}/"))
        });
    if url.starts_with("https://") && url.len() > "https://".len() || local {
        Ok(url.to_owned())
    } else {
        Err(format!(
            "{url:?} isn't a server address: it starts with https:// (or http://localhost)"
        ))
    }
}

/// The server's address: the variable, else the file. `None`: none set.
pub fn server_url(folders: &Folders) -> Result<Option<String>, String> {
    if let Some(v) = std::env::var_os(SERVER_VARIABLE).filter(|v| !v.is_empty()) {
        let v = v
            .into_string()
            .map_err(|_| format!("{SERVER_VARIABLE} isn't text"))?;
        return check_url(&v).map(Some);
    }
    let path = server_file(folders);
    match std::fs::read(&path) {
        Ok(bytes) => {
            let file: ServerFile = serde_json::from_slice(&bytes)
                .map_err(|e| format!("{} can't be read: {e}", path.display()))?;
            check_url(&file.url).map(Some)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{} can't be read: {e}", path.display())),
    }
}

/// The address a sign-in goes to: `given`, else the one set ([`server_url`]), else the product's
/// team server named in release.conf (`release::team_server`). Only a sign-in falls back to the
/// product's server: with nothing set, the core still works alone.
pub fn sign_in_url(folders: &Folders, given: Option<&str>) -> Result<String, String> {
    if let Some(given) = given {
        return check_url(given);
    }
    if let Some(set) = server_url(folders)? {
        return Ok(set);
    }
    release::team_server()
        .map(|s| check_url(&s))
        .unwrap_or_else(|| Err("say which team server: rondun sign-in --server https://…".into()))
}

/// Keeps the server's address, written whole.
pub fn save_server_url(folders: &Folders, url: &str) -> Result<(), String> {
    let url = check_url(url)?;
    folders.create().map_err(|e| e.to_string())?;
    let bytes = serde_json::to_vec_pretty(&ServerFile { url }).map_err(|e| e.to_string())?;
    platform::replace_file(&server_file(folders), &bytes).map_err(|e| e.to_string())
}

/// The machine token, if this machine is signed in.
pub fn token(secrets: &dyn Secrets) -> Result<Option<String>, String> {
    secrets.get(TOKEN_SECRET).map_err(|e| e.to_string())
}

/// Why the stored sign-in isn't known. This is never a sign-out: nobody took the sign-in away.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotRead {
    /// The person didn't let rondun have it. Asking again shows them the question again.
    Refused(String),
    /// The secret store or the server's file can't be read.
    Failed(String),
}

/// Whether this machine is signed in, as far as the core knows now. `run::Core::sign_in` is the one
/// place that decides it; every route and round reads it there.
#[derive(Clone, Debug)]
pub enum SignIn {
    In(Server),
    /// No sign-in is stored. Only this may forget the person, or keep a new repository on this
    /// machine for good.
    Out,
    /// The server refused the stored sign-in (its machine was removed): the person signs in again.
    Ended,
    /// The system hasn't given the sign-in yet: it may be asking the person.
    Waiting,
    /// The stored sign-in couldn't be read: refused by the person, a locked store, no answer.
    Unreadable(NotRead),
}

impl SignIn {
    /// The server to talk to, or what the person hears without one.
    pub fn server(&self) -> Result<&Server, Refusal> {
        let not_now = |why: String| Err(Refusal::with_message(Code::Unavailable, why));
        match self {
            SignIn::In(server) => Ok(server),
            SignIn::Out | SignIn::Ended => Err(Refusal::new(Code::SignedOut)),
            SignIn::Waiting => not_now(
                "Your system hasn't given rondun its sign-in yet. If it asks whether rondun may \
                 use it, allow it, then try again."
                    .into(),
            ),
            SignIn::Unreadable(NotRead::Refused(_)) => not_now(
                "Your system didn't let rondun use its sign-in. rondun asks again in a few \
                 minutes: allow it then."
                    .into(),
            ),
            SignIn::Unreadable(NotRead::Failed(why)) => not_now(format!(
                "The sign-in stored on this computer can't be read: {why}"
            )),
        }
    }
}

/// One read of the stored sign-in, for a command, which waits for the answer.
impl From<Result<Option<Server>, NotRead>> for SignIn {
    fn from(read: Result<Option<Server>, NotRead>) -> SignIn {
        match read {
            Ok(Some(server)) => SignIn::In(server),
            Ok(None) => SignIn::Out,
            Err(why) => SignIn::Unreadable(why),
        }
    }
}

/// The server with this machine's token. `Ok(None)`: no sign-in is stored.
pub fn read_sign_in(
    folders: &Folders,
    secrets: &dyn Secrets,
    http: &reqwest::Client,
) -> Result<Option<Server>, NotRead> {
    let Some(url) = server_url(folders).map_err(NotRead::Failed)? else {
        return Ok(None);
    };
    match secrets.get(TOKEN_SECRET) {
        Ok(token) => Ok(token.map(|t| Server::new(http.clone(), &url, Some(t)))),
        Err(e @ SecretError::Refused(_)) => Err(NotRead::Refused(e.to_string())),
        Err(e) => Err(NotRead::Failed(e.to_string())),
    }
}

/// [`read_sign_in`] for a command, which says the reason.
pub fn signed_in_server(
    folders: &Folders,
    secrets: &dyn Secrets,
    http: &reqwest::Client,
) -> Result<Option<Server>, String> {
    read_sign_in(folders, secrets, http).map_err(|e| match e {
        NotRead::Refused(why) | NotRead::Failed(why) => why,
    })
}

/// The core's way to find its server, read again each time it has none.
pub fn find_server(
    folders: Folders,
    secrets: Arc<dyn Secrets + Send + Sync>,
    net: &NetConfig,
) -> Result<FindServer, String> {
    let http = http_client(net).map_err(|e| e.to_string())?;
    Ok(Box::new(move || {
        read_sign_in(&folders, secrets.as_ref(), &http)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_https_or_this_machine_is_an_address() {
        assert_eq!(
            check_url("https://sync.example.com/").unwrap(),
            "https://sync.example.com"
        );
        assert!(check_url("http://localhost:8080").is_ok());
        assert!(check_url("http://127.0.0.1").is_ok());
        assert!(check_url("http://sync.example.com").is_err());
        assert!(check_url("http://localhost.example.com").is_err());
        assert!(check_url("https://").is_err());
        assert!(check_url("sync.example.com").is_err());
    }

    #[test]
    fn a_sign_in_goes_to_the_given_then_the_saved_then_the_products_server() {
        let dir = std::env::temp_dir().join(format!("as-config-{}", uuid::Uuid::new_v4()));
        let vars = platform::Vars {
            rondun_home: Some(dir.clone()),
            home: Some(dir.clone()),
            // Windows names the core's pipe after the user.
            user_id: Some("S-1-5-21-1-2-3-1001".into()),
            ..platform::Vars::default()
        };
        let folders = Folders::resolve(platform::Os::current(), &vars).unwrap();
        if std::env::var_os(SERVER_VARIABLE).is_none() {
            let product = release::team_server().expect("release.conf names the team server");
            assert_eq!(sign_in_url(&folders, None).unwrap(), product);
            // Nothing was saved by asking: the core still has no server.
            assert_eq!(server_url(&folders).unwrap(), None);
            save_server_url(&folders, "https://sync.example.com").unwrap();
            assert_eq!(
                sign_in_url(&folders, None).unwrap(),
                "https://sync.example.com"
            );
            assert_eq!(
                sign_in_url(&folders, Some("http://localhost:9")).unwrap(),
                "http://localhost:9"
            );
            assert!(sign_in_url(&folders, Some("http://sync.example.com")).is_err());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_address_and_the_token_make_the_server() {
        let dir = std::env::temp_dir().join(format!("as-config-{}", uuid::Uuid::new_v4()));
        let vars = platform::Vars {
            rondun_home: Some(dir.clone()),
            home: Some(dir.clone()),
            // Windows names the core's pipe after the user.
            user_id: Some("S-1-5-21-1-2-3-1001".into()),
            ..platform::Vars::default()
        };
        let folders = Folders::resolve(platform::Os::current(), &vars).unwrap();
        let secrets = platform::secrets::FileSecrets::new(folders.secrets());
        let http = http_client(&NetConfig::default()).unwrap();
        // The variable isn't set in tests; only the file counts.
        if std::env::var_os(SERVER_VARIABLE).is_none() {
            assert_eq!(server_url(&folders).unwrap(), None);
            save_server_url(&folders, "https://sync.example.com/").unwrap();
            assert_eq!(
                server_url(&folders).unwrap().as_deref(),
                Some("https://sync.example.com")
            );
            assert!(
                signed_in_server(&folders, &secrets, &http)
                    .unwrap()
                    .is_none()
            );
            secrets.set(TOKEN_SECRET, "asm_x").unwrap();
            assert!(
                signed_in_server(&folders, &secrets, &http)
                    .unwrap()
                    .is_some()
            );
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
