//! Connecting a machine to the team server with a code the person approves in the browser (plan
//! 01, 3.2): `POST /v0/sign-ins`, show the code and the address, ask how it stands until it is
//! approved, refused or out of time, then take the token once with `POST /v0/sign-ins/{code}/use`.
//!
//! The code's states are the server's (`rules::people::SignInStatus`); this side only reads
//! them. The token goes to the system's secret store, under [`TOKEN_SECRET`]; only the core and
//! the team commands read it.

use crate::net::{NetConfig, Reply, Server, http_client};
use api::requests::{MachineToken, SignInAnswer, SignInStart, SignInStatusAnswer, SignInUse};
use api::{ErrorBody, MachineId};
use platform::Folders;
use platform::secrets::Secrets;
use rules::people::SignInStatus;
use std::path::Path;
use std::time::Duration;

/// The secret's name for the machine token.
pub const TOKEN_SECRET: &str = "machine-token";

/// How often the waiting machine asks.
pub const POLL_EVERY: Duration = Duration::from_secs(2);

/// Why a sign-in ended without a token.
#[derive(Clone, Debug, PartialEq)]
pub enum SignInError {
    /// The person refused the code in the browser.
    Refused,
    /// The code ran out (10 minutes) before it was approved.
    Expired,
    /// The code was used already (by this machine's earlier try).
    Used,
    /// The server answered with a refusal.
    Server(Box<ErrorBody>),
    /// 426: update rondun first.
    UpdateRequired,
    /// No answer from the server.
    NoAnswer(String),
    /// The local store couldn't give or replace this machine's id.
    Local(String),
}

impl std::fmt::Display for SignInError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SignInError::Refused => f.write_str("the code was refused in the browser"),
            SignInError::Expired => f.write_str("the code ran out; run sign-in again"),
            SignInError::Used => f.write_str("the code was already used; run sign-in again"),
            SignInError::Server(b) => f.write_str(&b.error.message),
            SignInError::UpdateRequired => f.write_str("update rondun, then sign in again"),
            SignInError::NoAnswer(why) => write!(f, "the server didn't answer: {why}"),
            SignInError::Local(why) => write!(f, "the local store: {why}"),
        }
    }
}

impl std::error::Error for SignInError {}

fn fail<T>(reply: Reply<T>) -> SignInError {
    match reply {
        Reply::Refused { body, .. } | Reply::NotMember(body) => SignInError::Server(Box::new(body)),
        Reply::UpdateRequired(_) => SignInError::UpdateRequired,
        Reply::SignedOut => SignInError::Refused,
        Reply::NoAnswer(why) => SignInError::NoAnswer(why),
        Reply::Done { .. } => SignInError::NoAnswer("unexpected answer".into()),
    }
}

/// Signs this machine in. `show` is called once with the code and the address to open. A
/// server that doesn't answer while waiting is asked again; the code's own expiry ends the wait.
pub async fn sign_in(
    server: &Server,
    machine: &MachineId,
    machine_name: &str,
    poll_every: Duration,
    show: impl FnOnce(&SignInAnswer),
) -> Result<MachineToken, SignInError> {
    let start = SignInStart {
        machine: machine.clone(),
        machine_name: machine_name.to_owned(),
    };
    let code: SignInAnswer = match server.route("sign_in_start", &[], None, Some(&start)).await {
        Reply::Done { answer, .. } => answer,
        other => return Err(fail(other)),
    };
    show(&code);
    let mut misses = 0u32;
    loop {
        let status: Reply<SignInStatusAnswer> = server
            .route::<(), _>("sign_in_status", &[&code.code], None, None)
            .await;
        let status = match status {
            Reply::Done { answer, .. } => answer.status,
            Reply::NoAnswer(why) => {
                misses += 1;
                // Ten minutes is the code's life; past that many misses, give up.
                if u64::from(misses) * poll_every.as_millis().max(1) as u64 > 600_000 {
                    return Err(SignInError::NoAnswer(why));
                }
                tokio::time::sleep(poll_every).await;
                continue;
            }
            other => return Err(fail(other)),
        };
        match status.known() {
            Some(SignInStatus::Waiting) => tokio::time::sleep(poll_every).await,
            Some(SignInStatus::Approved) => break,
            Some(SignInStatus::Refused) => return Err(SignInError::Refused),
            Some(SignInStatus::Expired) => return Err(SignInError::Expired),
            Some(SignInStatus::Used) => return Err(SignInError::Used),
            // A word this version doesn't know: keep asking until the code runs out.
            None => tokio::time::sleep(poll_every).await,
        }
    }
    let used = SignInUse {
        machine: machine.clone(),
    };
    match server
        .route("sign_in_use", &[&code.code], None, Some(&used))
        .await
    {
        Reply::Done { answer, .. } => Ok(answer),
        other => Err(fail(other)),
    }
}

/// What [`sign_in_here`] shows the person.
#[derive(Debug)]
pub enum Shown<'a> {
    /// The code to approve, and where.
    Code(&'a SignInAnswer),
    /// The server refused this machine's id for good; it signs in again as a new machine.
    NewMachine {
        old: &'a MachineId,
        new: &'a MachineId,
    },
}

impl SignInError {
    /// The server refused this machine's id for good: removed from the team, or another
    /// person's (409 `wrong_state`).
    pub fn machine_refused(&self) -> bool {
        matches!(self, SignInError::Server(b) if b.error.code.known() == Some(rules::Code::WrongState))
    }
}

/// Signs in with this machine's id, kept in the store at `store`. When the server refuses the
/// id for good ([`SignInError::machine_refused`]), the store replaces it under its lock
/// (`store::Store::replace_machine_id`) and the sign-in starts again, once, with a new code.
/// Returns the id the token belongs to.
pub async fn sign_in_here(
    server: &Server,
    store: &Path,
    machine_name: &str,
    poll_every: Duration,
    mut show: impl FnMut(Shown<'_>),
) -> Result<(MachineId, MachineToken), SignInError> {
    let local = |e: store::StoreError| SignInError::Local(e.to_string());
    let now = crate::daemon::system_now;
    let mut machine = MachineId::new(
        store::Store::open(store)
            .and_then(|mut s| s.machine_id(now()))
            .map_err(local)?,
    );
    let mut renewed = false;
    loop {
        match sign_in(server, &machine, machine_name, poll_every, |c| {
            show(Shown::Code(c))
        })
        .await
        {
            Ok(token) => return Ok((machine, token)),
            Err(e) if e.machine_refused() && !renewed => {
                let new = MachineId::new(
                    store::Store::open(store)
                        .and_then(|mut s| s.replace_machine_id(machine.as_str(), now()))
                        .map_err(local)?,
                );
                show(Shown::NewMachine {
                    old: &machine,
                    new: &new,
                });
                machine = new;
                renewed = true;
            }
            Err(e) => return Err(e),
        }
    }
}

/// The name teammates see for this machine: `given`, else the `HOSTNAME` or `COMPUTERNAME`
/// variable, else "this machine".
pub fn machine_name(given: Option<String>) -> String {
    given
        .or_else(|| std::env::var("HOSTNAME").ok())
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| "this machine".into())
}

/// The whole of a sign-in, shared by `rondun sign-in` and the desktop app's Sign in: makes the
/// store's folder (the machine id's home), signs in to `url` ([`sign_in_here`]), then keeps the
/// address beside the store and the token in the secret store. Nothing is kept unless the
/// server gave a token.
#[allow(clippy::too_many_arguments)]
pub async fn sign_in_and_keep(
    folders: &Folders,
    secrets: &dyn Secrets,
    net: &NetConfig,
    url: &str,
    machine_name: &str,
    poll_every: Duration,
    show: impl FnMut(Shown<'_>),
) -> Result<MachineToken, SignInError> {
    let local = |e: String| SignInError::Local(e);
    folders.create().map_err(|e| local(e.to_string()))?;
    let store = folders.data().join(store::FILE_NAME);
    drop(store::Store::open(&store).map_err(|e| local(e.to_string()))?);
    let http = http_client(net).map_err(|e| local(e.to_string()))?;
    let server = Server::new(http, url, None);
    let (_, token) = sign_in_here(&server, &store, machine_name, poll_every, show).await?;
    crate::config::save_server_url(folders, url).map_err(local)?;
    secrets
        .set(TOKEN_SECRET, &token.token)
        .map_err(|e| local(e.to_string()))?;
    crate::config::mark_sign_in_change(folders);
    Ok(token)
}

/// Forgets this machine's token. `true` when there was one. The repositories and their records
/// stay, and so does the server's address.
pub fn sign_out(folders: &Folders, secrets: &dyn Secrets) -> Result<bool, String> {
    let had = secrets.delete(TOKEN_SECRET).map_err(|e| e.to_string())?;
    if had {
        crate::config::mark_sign_in_change(folders);
    }
    Ok(had)
}
