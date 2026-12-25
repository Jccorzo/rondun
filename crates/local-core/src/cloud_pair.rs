//! A Claude Code cloud session's events on the team board (`rules::cloud_pair`): signed with a
//! cloud key when one reaches the server, else through pairing with the connector.
//!
//! Every event that moves the session is queued and sent to one route, the cloud session events
//! route, the same way in both cases; only the credential differs ([`Via`]):
//!
//! - **A cloud key.** In [`crate::net::CLOUD_KEY_VARIABLE`] (sent as the bearer), or added by the
//!   cloud's proxy as a network secret (the team server answers [`probe`]). Nothing is paired: the
//!   server takes the events at once as the key's maker's.
//! - **Pairing**, when no key reaches the server (it answers 401 to [`probe`]):
//!
//! - at its start, the hook makes a secret, keeps it in `~/.rondun/cloud/pair-<session>` (mode
//!   600, written whole, never changed after) and tells the agent to call `sync_pair` with it;
//! - every event that moves the session is queued in `pair-<session>.state` (written whole under
//!   a lock) and the queue is sent to the server's events route with the secret in a header. The
//!   server holds the events until the session pairs, then applies them as the person's;
//! - an answer settles each sent change: taken (2xx) or refused for good (4xx) leave the queue;
//!   a busy server (5xx, 503) or no answer keep them for the next event. A refusal of the whole
//!   session (the pairing expired, was revoked, or another secret owns it) ends it: nothing more
//!   is queued or sent.
//!
//! A cloud key, when there is one, wins: no secret is made, and nothing is paired.
//!
//! Messages for the session come with the answer to its events ([`Hears`]), once the server knows
//! whose session it is. At a start and at a prompt the hook sends its queue before it answers the
//! tool, and waits [`ASK_WAIT`] at most, so a message sent while the session was idle reaches the
//! agent at that very prompt. After a tool nothing is asked before the answer: the request that
//! goes after it brings the messages, and the next tool's answer gives them. What the hook gave
//! to the agent is reported with the next event's request, because the hook notes it last: a tool
//! that stops the hook drops its answer.
//!
//! The repository is named by `rules::cloud_pair::cloud_repository`, so a cloud session and a
//! laptop's clone land on one board; an address of a form it doesn't know is reported to the
//! agent by the hook and nothing is sent.
//!
//! The environment's network access must allow the team server's host; only the person can do
//! that, once per environment. When the sandbox's proxy refuses the host (a 403 that isn't the
//! server's own answer, or no connection at all), the hook says so once, at a start, and asks
//! for the host; it isn't taken for "signed out". Requests then wait longer each time (from 30
//! seconds up to 10 minutes) instead of being tried at every event.

use crate::net::{NetConfig, Reply, http_client, sort};
use api::connector::{CloudEventsAnswer, CloudEventsRequest, PAIR_SECRET_HEADER};
use api::requests::{BATCH_MAX, Change, ChangeBody};
use api::views::MessageView;
use api::word::Word;
use api::{ChangeId, MessageId, SessionId, Time, VERSION_HEADER};
use platform::Folders;
use rules::Millis;
use rules::cloud_pair::{PairState, host_instruction, pair_instruction, secret_ok, session_id_ok};
use rules::message::given_at;
use rules::session::{Agent, HookEvent, PauseReason, Thread};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::time::Duration;

/// The cloud's id of the session, set in every Claude Code cloud sandbox.
pub const SESSION_VARIABLE: &str = "CLAUDE_CODE_REMOTE_SESSION_ID";
/// How long one request of this module may take: the hook's time is short.
pub const REQUEST_WAIT: Duration = Duration::from_secs(3);
/// How long the request before the tool's answer may take ([`Moment::BeforeAnswer`]).
pub const ASK_WAIT: Duration = Duration::from_secs(1);
/// How long the lock on the state file is waited for.
const LOCK_WAIT: Duration = Duration::from_secs(1);

/// One cloud session's files: its queue and state, and its pairing secret when it pairs.
#[derive(Clone, Debug)]
pub struct Pairing {
    dir: PathBuf,
    session: String,
    /// The cloud key the sandbox holds itself, sent as the bearer.
    key: Option<String>,
}

/// How a cloud session's events are signed. Decided at its start, kept in the state file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Via {
    /// A cloud key: the sandbox's own, or one the cloud's proxy adds.
    Key,
    /// The pairing secret, and `sync_pair` through the connector.
    Secret,
}

/// What `pair-<session>.state` holds: the events not yet taken, and what the server last said.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairFile {
    /// How the events are signed; `None` until the session's start decided it.
    #[serde(default)]
    pub via: Option<Via>,
    #[serde(default)]
    pub queue: Vec<Change>,
    /// The server said the session is paired: the agent isn't asked again.
    #[serde(default)]
    pub paired: bool,
    /// The server refused the session for good: nothing more is sent.
    #[serde(default)]
    pub ended: bool,
    /// The last request couldn't reach the team server's host.
    #[serde(default)]
    pub blocked: bool,
    /// The agent was told to ask for the host: it is said once.
    #[serde(default)]
    pub host_told: bool,
    /// Requests that didn't reach the server in a row, and when the next may go (the machine's
    /// milliseconds).
    #[serde(default)]
    pub misses: u32,
    #[serde(default)]
    pub quiet_until: Option<i64>,
}

/// The first wait after a request that didn't reach the server, and the longest.
pub const FIRST_WAIT: Millis = Millis(30_000);
pub const LONGEST_WAIT: Millis = Millis::minutes(10);

impl PairFile {
    /// Whether a request may go at `now`.
    pub fn may_send(&self, now: Millis) -> bool {
        !self.ended && self.quiet_until.is_none_or(|t| now.0 >= t)
    }

    /// Records whether a request reached the team server.
    fn reached(&mut self, reached: bool, blocked: bool, now: Millis) {
        if reached {
            self.misses = 0;
            self.quiet_until = None;
            self.blocked = false;
            return;
        }
        self.misses = self.misses.saturating_add(1);
        let wait = FIRST_WAIT
            .0
            .saturating_mul(1i64 << self.misses.saturating_sub(1).min(16))
            .min(LONGEST_WAIT.0);
        self.quiet_until = Some(now.0.saturating_add(wait));
        self.blocked = blocked;
    }
}

/// When a request goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Moment {
    /// The tool waits for its answer: [`ASK_WAIT`] at most, and a request that didn't reach the
    /// server isn't counted, because the same one goes again after the answer.
    BeforeAnswer,
    AfterAnswer,
}

/// The session whose messages a request asks for, and those its hook gave to the agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hears {
    pub session: SessionId,
    pub shown: Vec<MessageId>,
}

/// How a request ended.
#[derive(Clone, Debug, PartialEq)]
#[allow(clippy::large_enum_variant)] // one per hook run, on the stack briefly
pub enum Sent<T> {
    /// The sandbox's proxy refused the host, or no connection could be made.
    Blocked(String),
    /// The team server answered (or a gateway in front of it did, with an error).
    Answered(Reply<T>),
}

/// What [`probe`] found out about the sandbox.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyProbe {
    /// The proxy adds a cloud key: no pairing.
    Key,
    /// No credential reaches the server: pair.
    NoKey,
    /// The environment's network access doesn't let the sandbox reach the host.
    Blocked,
    /// The server didn't say.
    Unknown,
}

impl Pairing {
    /// This hook's session, when it runs in a Claude Code cloud sandbox.
    pub fn here(
        agent: Agent,
        folders: &Folders,
        var: impl Fn(&str) -> Option<String>,
    ) -> Option<Pairing> {
        if agent != Agent::ClaudeCode || var("CLAUDE_CODE_REMOTE").as_deref() != Some("true") {
            return None;
        }
        let key = var(crate::net::CLOUD_KEY_VARIABLE)
            .map(|k| k.trim().to_owned())
            .filter(|k| !k.is_empty());
        let session = var(SESSION_VARIABLE).filter(|s| session_id_ok(s))?;
        Some(Pairing {
            dir: folders.dot().join("cloud"),
            session,
            key,
        })
    }

    /// How the session's events are signed, as far as it is decided: a key in the sandbox
    /// decides at once; otherwise its start did, or an older start left a secret.
    pub fn via(&self) -> Option<Via> {
        if self.key.is_some() {
            return Some(Via::Key);
        }
        self.load()
            .via
            .or_else(|| self.secret().map(|_| Via::Secret))
    }

    /// Whether the server knows whose session this is, so it may have messages for it.
    pub fn known(&self) -> bool {
        let state = self.load();
        !state.ended && (state.paired || self.via() == Some(Via::Key))
    }

    /// Whether the session's events are queued: its start decided how they are signed.
    pub fn reports(&self) -> bool {
        self.via().is_some()
    }

    pub fn session(&self) -> &str {
        &self.session
    }

    fn secret_path(&self) -> PathBuf {
        self.dir.join(format!("pair-{}", self.session))
    }

    fn state_path(&self) -> PathBuf {
        self.dir.join(format!("pair-{}.state", self.session))
    }

    fn lock_path(&self) -> PathBuf {
        self.dir.join(format!("pair-{}.lock", self.session))
    }

    /// The session's secret, when it has one.
    pub fn secret(&self) -> Option<String> {
        let text = std::fs::read_to_string(self.secret_path()).ok()?;
        let text = text.trim();
        secret_ok(text).then(|| text.to_owned())
    }

    /// The session's secret, made now when it has none. Made once: a later start (a resume, a
    /// compaction) keeps it.
    pub fn make_secret(&self) -> std::io::Result<String> {
        if let Some(s) = self.secret() {
            return Ok(s);
        }
        std::fs::create_dir_all(&self.dir)?;
        let _held = platform::FileLock::acquire(&self.lock_path(), LOCK_WAIT)?;
        if let Some(s) = self.secret() {
            return Ok(s);
        }
        let secret = new_secret();
        platform::replace_private_file(&self.secret_path(), secret.as_bytes())?;
        Ok(secret)
    }

    /// The state file as it is now.
    pub fn load(&self) -> PairFile {
        std::fs::read(self.state_path())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    /// Changes the state file under its lock, written whole.
    fn edit<T>(&self, change: impl FnOnce(&mut PairFile) -> T) -> std::io::Result<T> {
        std::fs::create_dir_all(&self.dir)?;
        platform::edit_file(
            &self.state_path(),
            &self.lock_path(),
            LOCK_WAIT,
            |old| -> std::io::Result<(Option<Vec<u8>>, T)> {
                let mut file: PairFile = old
                    .and_then(|b| serde_json::from_slice(b).ok())
                    .unwrap_or_default();
                let value = change(&mut file);
                let bytes = serde_json::to_vec(&file).map_err(std::io::Error::other)?;
                Ok((Some(bytes), value))
            },
        )
    }

    /// Queues one change; the queue keeps at most [`BATCH_MAX`], and nothing once ended.
    pub fn queue(&self, change: Change) -> std::io::Result<()> {
        self.edit(|f| {
            if !f.ended && f.queue.len() < BATCH_MAX && !f.queue.iter().any(|c| c.id == change.id) {
                f.queue.push(change);
            }
        })
    }

    /// At a session's start: decides how its events are signed, and the lines for the agent.
    /// A key in the sandbox decides at once. Else the server is asked whether a cloud key reaches
    /// it, unless the session has its secret already; with a key, nothing is made or paired.
    /// When the host is blocked, the agent is asked, once, to have the person allow it.
    pub async fn start(&self, server_url: &str, now: Millis) -> Option<String> {
        let state = self.load();
        if self.key.is_some() {
            if state.via != Some(Via::Key) {
                let _ = self.edit(|f| f.via = Some(Via::Key));
            }
            return None;
        }
        if state.paired || state.ended || state.via == Some(Via::Key) {
            return None;
        }
        let mut blocked = state.blocked;
        if self.secret().is_none() && state.may_send(now) {
            match probe(server_url).await {
                KeyProbe::Key => {
                    let _ = self.edit(|f| {
                        f.reached(true, false, now);
                        f.via = Some(Via::Key);
                    });
                    return None;
                }
                KeyProbe::Blocked => {
                    let _ = self.edit(|f| f.reached(false, true, now));
                    blocked = true;
                }
                KeyProbe::NoKey => {
                    let _ = self.edit(|f| f.reached(true, false, now));
                }
                KeyProbe::Unknown => {}
            }
        }
        let secret = self.make_secret().ok()?;
        let _ = self.edit(|f| f.via = Some(Via::Secret));
        let mut lines = Vec::new();
        if blocked && !state.host_told {
            let host = host_of(server_url).unwrap_or_else(|| server_url.to_owned());
            lines.push(host_instruction(&host));
            let _ = self.edit(|f| f.host_told = true);
        }
        lines.push(pair_instruction(&self.session, &secret));
        Some(lines.join("\n\n"))
    }

    /// Sends the queue, signed as [`Pairing::via`] says, then settles it with the answer. Waits
    /// out [`PairFile::quiet_until`]. `repository`: the key `rules::cloud_pair::cloud_repository`
    /// named; an unknown one is never sent.
    ///
    /// `hears`: with the queue, or alone when it reports something or the tool waits, it reports
    /// what the agent was given and asks what the session hasn't been shown. The answer is
    /// `Some` when the server dealt with the reports and listed the messages; `None` (no answer,
    /// a server from before messages, a session it doesn't know) leaves both for the next event.
    pub async fn send(
        &self,
        server_url: &str,
        repository: &str,
        repository_name: &str,
        hears: Option<&Hears>,
        moment: Moment,
        now: Millis,
    ) -> Option<Vec<MessageView>> {
        let credential = match self.via() {
            Some(Via::Key) => Credential {
                bearer: self.key.as_deref(),
                secret: None,
            },
            Some(Via::Secret) => Credential {
                bearer: None,
                secret: Some(self.secret()?),
            },
            None => return None,
        };
        let state = self.load();
        let asks = hears.is_some_and(|h| moment == Moment::BeforeAnswer || !h.shown.is_empty());
        if !state.may_send(now) || (state.queue.is_empty() && !asks) {
            return None;
        }
        let req = CloudEventsRequest {
            repository: repository.to_owned(),
            repository_name: repository_name.to_owned(),
            changes: state.queue,
            session: hears.map(|h| h.session.clone()),
            shown: hears.map(|h| h.shown.clone()).unwrap_or_default(),
        };
        let wait = match moment {
            Moment::BeforeAnswer => ASK_WAIT,
            Moment::AfterAnswer => REQUEST_WAIT,
        };
        let reply = post(server_url, &self.session, &credential, &req, wait).await;
        let _ = self.edit(|f| {
            let mut after = f.clone();
            settle(&mut after, &reply, now);
            let missed = after.misses > f.misses;
            if !(missed && moment == Moment::BeforeAnswer) {
                *f = after;
            }
        });
        match reply {
            Sent::Answered(Reply::Done { answer, .. }) => answer.messages,
            _ => None,
        }
    }
}

/// The host of the team server's address, as the environment's network access names it.
pub fn host_of(server_url: &str) -> Option<String> {
    reqwest::Url::parse(server_url)
        .ok()?
        .host_str()
        .map(str::to_owned)
}

/// A new secret: 256 bits, as 64 small hexadecimal digits. The bits come from the system's
/// random source through four version 4 UUIDs (488 random bits), hashed to 256.
fn new_secret() -> String {
    let mut h = Sha256::new();
    for _ in 0..4 {
        h.update(uuid::Uuid::new_v4().as_bytes());
    }
    let digest = h.finalize();
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// What one sent queue's answer does to the state file. Only the changes the answer names leave
/// the queue; a change queued since stays.
pub fn settle(file: &mut PairFile, sent: &Sent<CloudEventsAnswer>, now: Millis) {
    let reply = match sent {
        Sent::Blocked(_) => {
            file.reached(false, true, now);
            return;
        }
        Sent::Answered(r) => r,
    };
    // A refusal in the server's own words; anything else came from in between.
    let ours = |body: &api::ErrorBody| body.error.code.known().is_some();
    match reply {
        Reply::Done { answer, .. } => {
            file.reached(true, false, now);
            if answer.state.known() == Some(PairState::Paired) {
                file.paired = true;
            }
            let taken: Vec<&ChangeId> = answer
                .results
                .iter()
                // Kept for the next event: the server was busy, or too many wait to pair.
                .filter(|r| !(r.status == 503 || r.status >= 500))
                .map(|r| &r.id)
                .collect();
            file.queue.retain(|c| !taken.contains(&&c.id));
        }
        // The whole session is refused: another secret owns it, it expired, or its person's
        // authority lapsed. Nothing more is sent.
        Reply::Refused { status, body } if (400..500).contains(status) && ours(body) => {
            file.reached(true, false, now);
            file.ended = true;
            file.queue.clear();
        }
        Reply::NotMember(body) if ours(body) => {
            file.reached(true, false, now);
            file.ended = true;
            file.queue.clear();
        }
        // No answer, a busy server, an answer not in the server's words, an update needed:
        // the queue waits, longer each time.
        _ => file.reached(false, false, now),
    }
}

/// The change for one hook event of a stored session.
#[allow(clippy::too_many_arguments)]
pub fn session_change(
    session: &str,
    agent: Agent,
    external_id: &str,
    generation: i64,
    attended: bool,
    event: HookEvent,
    reason: Option<PauseReason>,
    title: Option<String>,
    seq: i64,
    at: Millis,
) -> Change {
    Change {
        id: ChangeId::new(uuid::Uuid::new_v4().to_string()),
        seq,
        at: Time(at.0),
        body: ChangeBody::SessionEvent {
            session: SessionId::new(session),
            agent: Word(agent),
            external_id: external_id.to_owned(),
            generation: i32::try_from(generation).unwrap_or(i32::MAX),
            attended,
            event: Word(event),
            reason: reason.map(Word),
            title,
            limit_resets_at: None,
            child: false,
        },
    }
}

/// Whether the request that goes with an event asks for the session's messages: at the events
/// that can give them to the agent, and at a turn's end, so they are here before the next prompt.
/// A subagent's events don't ask: they would many times over, for messages none of them may give.
pub fn asks(event: HookEvent, thread: Thread) -> bool {
    given_at(event, thread) || event == HookEvent::TurnDone
}

/// Whether the hook asks before it answers the tool, which waits for it ([`ASK_WAIT`]). Never
/// after a tool: that would hold up every step of the agent.
pub fn asks_first(event: HookEvent) -> bool {
    matches!(event, HookEvent::Start | HookEvent::Prompt)
}

/// Whether an event is sent: those that move a session on the board. Before an edit moves
/// nothing, and sending it would hold the edit up.
pub fn sends(event: HookEvent) -> bool {
    event != HookEvent::BeforeEdit
}

/// Asks the team server who this sandbox is, without a key of its own: 401 means no cloud key
/// reaches it; a refused host means the environment's network access blocks it.
pub async fn probe(server_url: &str) -> KeyProbe {
    let route = api::routes::route("cloud_key_scope").expect("the route exists");
    let url = format!("{}{}", server_url.trim_end_matches('/'), route.path);
    let asked = request::<serde_json::Value>(
        reqwest::Method::GET,
        &url,
        &Credential::NONE,
        None,
        REQUEST_WAIT,
    );
    match asked.await {
        Sent::Blocked(_) => KeyProbe::Blocked,
        Sent::Answered(Reply::Done { .. }) => KeyProbe::Key,
        Sent::Answered(Reply::SignedOut) => KeyProbe::NoKey,
        Sent::Answered(_) => KeyProbe::Unknown,
    }
}

/// One request from the sandbox, sorted. A connection that can't be made (the proxy refused the
/// tunnel, the connection was refused, or no answer in time), or a 403 or 407 that isn't in the
/// server's words, is [`Sent::Blocked`]: the sandbox's proxy stands between.
async fn request<T: serde::de::DeserializeOwned>(
    method: reqwest::Method,
    url: &str,
    credential: &Credential<'_>,
    body: Option<Vec<u8>>,
    wait: Duration,
) -> Sent<T> {
    let http = match NetConfig::from_env().and_then(|c| http_client(&c)) {
        Ok(h) => h,
        Err(e) => return Sent::Answered(Reply::NoAnswer(e.to_string())),
    };
    let mut req = http
        .request(method, url)
        .header(VERSION_HEADER, api::THIS_VERSION)
        .timeout(wait);
    if let Some(s) = &credential.secret {
        req = req.header(PAIR_SECRET_HEADER, s.as_str());
    }
    if let Some(k) = credential.bearer {
        req = req.bearer_auth(k);
    }
    if let Some(b) = body {
        req = req
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(b);
    }
    let resp = match req.send().await {
        Ok(r) => r,
        Err(e) => return Sent::Blocked(e.to_string()),
    };
    let status = resp.status().as_u16();
    let bytes = match resp.bytes().await {
        Ok(b) => b,
        Err(e) => return Sent::Answered(Reply::NoAnswer(e.to_string())),
    };
    if matches!(status, 403 | 407)
        && serde_json::from_slice::<api::ErrorBody>(&bytes)
            .ok()
            .and_then(|b| b.error.code.known())
            .is_none()
    {
        return Sent::Blocked(format!("{status} from the sandbox's proxy"));
    }
    Sent::Answered(sort(status, &bytes))
}

/// What a request carries: a cloud key the sandbox holds, or the pairing secret; neither when
/// the cloud's proxy adds the key, or for the probe.
struct Credential<'a> {
    bearer: Option<&'a str>,
    secret: Option<String>,
}

impl Credential<'_> {
    const NONE: Credential<'static> = Credential {
        bearer: None,
        secret: None,
    };
}

async fn post(
    server_url: &str,
    session: &str,
    credential: &Credential<'_>,
    req: &CloudEventsRequest,
    wait: Duration,
) -> Sent<CloudEventsAnswer> {
    let route = api::routes::route("cloud_session_events").expect("the route exists");
    let url = format!(
        "{}{}",
        server_url.trim_end_matches('/'),
        api::routes::fill(route.path, &[session])
    );
    let Ok(body) = serde_json::to_vec(req) else {
        return Sent::Answered(Reply::NoAnswer("request body".into()));
    };
    request(reqwest::Method::POST, &url, credential, Some(body), wait).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use api::requests::ChangeResult;

    fn folders(name: &str) -> (Folders, PathBuf) {
        let home = std::env::temp_dir().join(format!("rondun-pair-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let vars = platform::Vars {
            home: Some(home.clone()),
            // What Windows' layout reads.
            local_app_data: Some(home.join("AppData").join("Local")),
            user_id: Some("S-1-5-21-1-2-3-1001".into()),
            ..platform::Vars::default()
        };
        (
            Folders::resolve(platform::Os::current(), &vars).unwrap(),
            home,
        )
    }

    fn cloud(extra: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let mut vars: Vec<(String, String)> = vec![
            ("CLAUDE_CODE_REMOTE".into(), "true".into()),
            (SESSION_VARIABLE.into(), "session_01abc".into()),
        ];
        for (k, v) in extra {
            vars.push(((*k).into(), (*v).into()));
        }
        move |name| {
            vars.iter()
                .rev()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.clone())
        }
    }

    fn change(n: i64) -> Change {
        session_change(
            "5f0c0000-0000-4000-8000-000000000001",
            Agent::ClaudeCode,
            "conv-1",
            1,
            true,
            HookEvent::Prompt,
            None,
            None,
            n,
            Millis(n),
        )
    }

    #[test]
    fn only_a_claude_code_cloud_session_without_a_key_pairs() {
        let (f, home) = folders("here");
        assert!(Pairing::here(Agent::ClaudeCode, &f, cloud(&[])).is_some());
        assert!(Pairing::here(Agent::Codex, &f, cloud(&[])).is_none());
        assert!(
            Pairing::here(Agent::ClaudeCode, &f, cloud(&[("CLAUDE_CODE_REMOTE", "")])).is_none()
        );
        // A key in the sandbox: the session reports with it, and never pairs.
        let keyed = Pairing::here(
            Agent::ClaudeCode,
            &f,
            cloud(&[(crate::net::CLOUD_KEY_VARIABLE, " asc_x ")]),
        )
        .unwrap();
        assert_eq!(keyed.via(), Some(Via::Key));
        assert_eq!(keyed.key.as_deref(), Some("asc_x"));
        let plain = Pairing::here(Agent::ClaudeCode, &f, cloud(&[])).unwrap();
        assert_eq!(plain.via(), None, "decided at the start");
        assert!(!plain.reports());
        assert!(
            Pairing::here(Agent::ClaudeCode, &f, cloud(&[(SESSION_VARIABLE, "a/b")])).is_none()
        );
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn the_secret_is_made_once_private_and_whole() {
        let (f, home) = folders("secret");
        let p = Pairing::here(Agent::ClaudeCode, &f, cloud(&[])).unwrap();
        assert_eq!(p.secret(), None);
        let s = p.make_secret().unwrap();
        assert!(secret_ok(&s), "{s}");
        assert_eq!(p.make_secret().unwrap(), s, "a second start keeps it");
        assert_eq!(p.secret().as_deref(), Some(s.as_str()));
        assert_ne!(platform::is_private(&p.secret_path()).unwrap(), Some(false));
        assert_ne!(new_secret(), new_secret());
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn the_queue_is_settled_by_the_answer() {
        let (f, home) = folders("queue");
        let p = Pairing::here(Agent::ClaudeCode, &f, cloud(&[])).unwrap();
        let (a, b, c) = (change(1), change(2), change(3));
        for x in [&a, &b, &c] {
            p.queue(x.clone()).unwrap();
        }
        p.queue(a.clone()).unwrap();
        assert_eq!(p.load().queue.len(), 3, "a change is queued once");
        let result = |c: &Change, status| ChangeResult {
            id: c.id.clone(),
            status,
            error: None,
        };
        // Held (202) leaves the queue; busy (503) stays; the third wasn't answered.
        let reply = Reply::Done {
            status: 200,
            answer: CloudEventsAnswer {
                server_time: Time(0),
                state: PairState::Pending.into(),
                results: vec![result(&a, 202), result(&b, 503)],
                messages: None,
            },
        };
        p.edit(|file| settle(file, &Sent::Answered(reply), T0))
            .unwrap();
        let left: Vec<ChangeId> = p.load().queue.iter().map(|c| c.id.clone()).collect();
        assert_eq!(left, vec![b.id.clone(), c.id.clone()]);
        assert!(!p.load().paired);
        // No answer: nothing moves.
        p.edit(|file| settle(file, &Sent::Answered(Reply::NoAnswer("down".into())), T0))
            .unwrap();
        assert_eq!(p.load().queue.len(), 2);
        // Paired: said so.
        let paired = Reply::Done {
            status: 200,
            answer: CloudEventsAnswer {
                server_time: Time(0),
                state: PairState::Paired.into(),
                results: vec![result(&b, 200), result(&c, 200)],
                messages: None,
            },
        };
        p.edit(|file| settle(file, &Sent::Answered(paired), T0))
            .unwrap();
        assert!(p.load().paired && p.load().queue.is_empty());
        // Refused as a whole: ended, and nothing more is queued.
        let refused = Reply::Refused {
            status: 410,
            body: api::ErrorBody::from_refusal(&rules::Refusal::new(rules::Code::Expired), None),
        };
        p.queue(change(4)).unwrap();
        p.edit(|file| settle(file, &Sent::Answered(refused), T0))
            .unwrap();
        p.queue(change(5)).unwrap();
        assert!(p.load().ended && p.load().queue.is_empty());
        let _ = std::fs::remove_dir_all(home);
    }

    const T0: Millis = Millis(1_000_000);

    #[test]
    fn a_blocked_host_waits_longer_each_time_and_isnt_signed_out() {
        let mut f = PairFile::default();
        assert!(f.may_send(T0));
        settle(
            &mut f,
            &Sent::Blocked("403 from the sandbox's proxy".into()),
            T0,
        );
        assert!(f.blocked && !f.ended, "a blocked host isn't a refusal");
        assert!(!f.may_send(T0) && !f.may_send(Millis(T0.0 + 29_000)));
        assert!(f.may_send(Millis(T0.0 + FIRST_WAIT.0)));
        settle(&mut f, &Sent::Blocked("refused".into()), T0);
        assert_eq!(f.quiet_until, Some(T0.0 + 2 * FIRST_WAIT.0));
        for _ in 0..20 {
            settle(&mut f, &Sent::Blocked("refused".into()), T0);
        }
        assert_eq!(f.quiet_until, Some(T0.0 + LONGEST_WAIT.0));
        // A 403 or 401 that isn't in the server's words doesn't end the session either.
        let other = Reply::Refused {
            status: 403,
            body: serde_json::from_str(r#"{"error":{"code":"proxy_says_no","message":"x"}}"#)
                .unwrap(),
        };
        settle(&mut f, &Sent::Answered(other), T0);
        assert!(!f.ended);
        // Reaching the server again clears the wait.
        let answer = Reply::Done {
            status: 200,
            answer: CloudEventsAnswer {
                server_time: Time(0),
                state: PairState::Pending.into(),
                results: vec![],
                messages: None,
            },
        };
        settle(&mut f, &Sent::Answered(answer), T0);
        assert!(f.may_send(T0) && !f.blocked && f.misses == 0);
    }

    #[test]
    fn the_host_is_named_as_the_network_access_list_names_it() {
        assert_eq!(
            host_of("https://api.rondun.com").as_deref(),
            Some("api.rondun.com")
        );
        assert_eq!(
            host_of("http://127.0.0.1:8080/").as_deref(),
            Some("127.0.0.1")
        );
    }

    #[test]
    fn a_tool_event_asks_on_the_main_thread_and_never_first() {
        for thread in [
            Thread::Main,
            Thread::Subagent,
            Thread::SubagentSession,
            Thread::Unknown,
        ] {
            assert!(asks(HookEvent::TurnDone, thread), "{thread:?}");
            for e in [HookEvent::Start, HookEvent::Prompt] {
                assert_eq!(
                    asks(e, thread),
                    thread != Thread::Subagent,
                    "{e} {thread:?}"
                );
            }
            let after = asks(HookEvent::AfterTools, thread);
            assert_eq!(after, thread == Thread::Main);
            assert!(!asks(HookEvent::BeforeEdit, thread) && !asks(HookEvent::End, thread));
        }
        assert!(asks_first(HookEvent::Start) && asks_first(HookEvent::Prompt));
        assert!(!asks_first(HookEvent::AfterTools) && !asks_first(HookEvent::TurnDone));
    }

    #[test]
    fn before_an_edit_is_not_sent() {
        assert!(!sends(HookEvent::BeforeEdit));
        for e in [
            HookEvent::Start,
            HookEvent::Prompt,
            HookEvent::TurnDone,
            HookEvent::End,
        ] {
            assert!(sends(e));
        }
    }
}
