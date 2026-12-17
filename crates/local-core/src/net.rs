//! The HTTPS client to the team server (plan 01, 4.1 and 4.4; 05, 4.4).
//!
//! rustls with the system's own certificate check (the platform verifier), never OpenSSL. Extra
//! roots come from `SSL_CERT_FILE`, so a sandbox's proxy with its own certificate works. Proxies
//! come from `HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY` and `NO_PROXY`. Every request sends the
//! machine token, if there is one, and this client's version.
//!
//! An answer is sorted into one [`Reply`], so every caller reacts the same way: 401 signs the
//! machine out, 403 moves the repository to `leaving`, 426 asks for an update, 5xx or no answer
//! keeps the row `pending`.

use api::routes::{Method, Route};
use api::{ErrorBody, VERSION_HEADER};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::sync::Once;
use std::time::Duration;

pub use api::SURFACE_HEADER;

pub use crate::local::Surface;

/// The variable that holds a cloud key in a sandbox whose cloud can't add it to requests itself
/// (and in the end-to-end tests). Plan 07, 6.2.
pub const CLOUD_KEY_VARIABLE: &str = "RONDUN_CLOUD_KEY";

/// How long one request may take before it counts as "no answer".
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Where the client's proxy and extra roots come from. [`NetConfig::from_env`] reads the
/// environment once; tests pass their own.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NetConfig {
    /// PEM text of extra roots to trust beside the system's (from `SSL_CERT_FILE`).
    pub extra_roots_pem: Option<Vec<u8>>,
    /// A proxy for every request, and the hosts that go direct. `None`: the environment's.
    pub proxy: Option<ProxyConfig>,
}

/// One proxy for all requests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProxyConfig {
    pub url: String,
    /// `NO_PROXY`'s format: hosts, domains and addresses, separated by commas.
    pub no_proxy: Option<String>,
}

impl NetConfig {
    /// The configuration from the environment: `SSL_CERT_FILE` is read here; the proxy
    /// variables are read by the HTTP client itself.
    pub fn from_env() -> Result<NetConfig, NetError> {
        let extra_roots_pem = match std::env::var_os("SSL_CERT_FILE") {
            Some(path) if !path.is_empty() => Some(std::fs::read(&path).map_err(|e| {
                NetError(format!(
                    "SSL_CERT_FILE ({}) can't be read: {e}",
                    std::path::Path::new(&path).display()
                ))
            })?),
            _ => None,
        };
        Ok(NetConfig {
            extra_roots_pem,
            proxy: None,
        })
    }
}

/// The client couldn't be built.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetError(pub String);

impl std::fmt::Display for NetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NetError {}

static PROVIDER: Once = Once::new();

/// Builds the HTTP client: rustls with ring and the platform verifier, extra roots, proxies.
pub fn http_client(config: &NetConfig) -> Result<reqwest::Client, NetError> {
    PROVIDER.call_once(|| {
        // ring, as hushrun uses; rustls marks it deprecated because it has no post-quantum key
        // exchange, which only aws-lc-rs (C code) offers today (docs/open-questions.md).
        // Another part of the process may have installed a provider already.
        #[allow(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        let _ = provider.install_default();
    });
    let mut b = reqwest::Client::builder()
        .timeout(REQUEST_TIMEOUT)
        .connect_timeout(Duration::from_secs(10))
        .user_agent(concat!("rondun/", env!("CARGO_PKG_VERSION")));
    if let Some(pem) = &config.extra_roots_pem {
        let certs = reqwest::Certificate::from_pem_bundle(pem)
            .map_err(|e| NetError(format!("SSL_CERT_FILE holds no readable certificate: {e}")))?;
        if certs.is_empty() {
            return Err(NetError("SSL_CERT_FILE holds no certificate".into()));
        }
        b = b.tls_certs_merge(certs);
    }
    if let Some(p) = &config.proxy {
        let proxy = reqwest::Proxy::all(&p.url)
            .map_err(|e| NetError(format!("proxy {}: {e}", p.url)))?
            .no_proxy(
                p.no_proxy
                    .as_deref()
                    .and_then(reqwest::NoProxy::from_string),
            );
        b = b.proxy(proxy);
    }
    b.build().map_err(|e| NetError(format!("HTTP client: {e}")))
}

/// How a request ended, sorted once so every caller reacts the same way (plan 01, 4.1).
#[derive(Clone, Debug, PartialEq)]
pub enum Reply<T> {
    /// 2xx, with the answer.
    Done { status: u16, answer: T },
    /// 409 or another 4xx with the code and the current state: the caller reacts without
    /// another request.
    Refused { status: u16, body: ErrorBody },
    /// 401: this machine must sign in again.
    SignedOut,
    /// 403 `not_member`: not in the team any more; the repository moves to `leaving`. Another
    /// 403 (`not_allowed`) is a [`Reply::Refused`].
    NotMember(ErrorBody),
    /// 426: this client is too old for the server.
    UpdateRequired(ErrorBody),
    /// 5xx, no answer, or an answer that can't be read: try again later; nothing changed here.
    NoAnswer(String),
}

impl<T> Reply<T> {
    /// Whether the server answered at all (the network is back).
    pub fn reached(&self) -> bool {
        !matches!(self, Reply::NoAnswer(_))
    }
}

/// The team server, as one machine talks to it.
#[derive(Clone, Debug)]
pub struct Server {
    http: reqwest::Client,
    /// Such as `https://sync.example.com`, without a trailing `/`.
    base: String,
    token: Option<String>,
    surface: Surface,
}

impl Server {
    pub fn new(http: reqwest::Client, base: &str, token: Option<String>) -> Server {
        Server {
            http,
            base: base.trim_end_matches('/').to_owned(),
            token,
            surface: Surface::Command,
        }
    }

    /// The server as a cloud sandbox reaches it (plan 07, 6.2), with the proxy and roots of the
    /// environment. A cloud key acts as an agent of the person who made it, so every call is
    /// made for [`Surface::Agent`]. `key`: sent as `Bearer` when the sandbox holds the key
    /// itself ([`CLOUD_KEY_VARIABLE`]). `None`: no `Authorization` header at all, because the
    /// cloud's proxy adds the key to requests for this host. A 401 then means no key reaches
    /// this sandbox.
    pub fn for_cloud(address: &str, key: Option<String>) -> Result<Server, NetError> {
        let http = http_client(&NetConfig::from_env()?)?;
        let key = key.filter(|k| !k.trim().is_empty());
        Ok(Server::new(http, address, key).for_surface(Surface::Agent))
    }

    /// The machine token it sends, if any.
    pub fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }

    pub fn for_surface(&self, surface: Surface) -> Server {
        Server {
            surface,
            ..self.clone()
        }
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    /// The HTTP client, for links to the file storage: they carry their own permission, so
    /// nothing of the server's (token, version, surface) is sent with them.
    pub(crate) fn http(&self) -> &reqwest::Client {
        &self.http
    }

    /// Calls one route of `api::ROUTES` with its placeholders filled in order, an optional
    /// query string and an optional JSON body.
    pub async fn call<B: Serialize, T: DeserializeOwned>(
        &self,
        route: &Route,
        params: &[&str],
        query: Option<&str>,
        body: Option<&B>,
    ) -> Reply<T> {
        let mut url = format!("{}{}", self.base, api::routes::fill(route.path, params));
        if let Some(q) = query {
            url.push('?');
            url.push_str(q);
        }
        self.send(route.method, &url, body).await
    }

    /// Calls a route by its name in `api::ROUTES`. Panics on an unknown name: that is a bug.
    pub async fn route<B: Serialize, T: DeserializeOwned>(
        &self,
        name: &str,
        params: &[&str],
        query: Option<&str>,
        body: Option<&B>,
    ) -> Reply<T> {
        let route = api::routes::route(name).unwrap_or_else(|| panic!("no route {name}"));
        self.call(route, params, query, body).await
    }

    /// Calls a filled path with its query string, as the core's socket received it, and
    /// returns the answer's JSON as it is.
    pub async fn raw(
        &self,
        method: Method,
        path_and_query: &str,
        body: Option<&serde_json::Value>,
    ) -> Reply<serde_json::Value> {
        let url = format!("{}{}", self.base, path_and_query);
        self.send(method, &url, body).await
    }

    /// [`Self::raw`] for a request a person makes through the core's socket. A `rate_limited`
    /// refusal (429) comes back as the server's refusal, with its body and `retry_after_ms`, so
    /// the person reads how long to wait: the socket carries no headers. Everything else is
    /// sorted as [`sort`] does; the core's own loops keep sending a 429 again later.
    pub async fn raw_for_person(
        &self,
        method: Method,
        path_and_query: &str,
        body: Option<&serde_json::Value>,
    ) -> Reply<serde_json::Value> {
        let url = format!("{}{}", self.base, path_and_query);
        match self.send_bytes(method, &url, body).await {
            Ok((429, bytes)) => match serde_json::from_slice::<ErrorBody>(&bytes) {
                Ok(body) if body.error.code.known() == Some(rules::Code::RateLimited) => {
                    Reply::Refused { status: 429, body }
                }
                _ => sort(429, &bytes),
            },
            Ok((status, bytes)) => sort(status, &bytes),
            Err(why) => Reply::NoAnswer(why),
        }
    }

    /// Opens a server-sent event stream (`api::routes::STREAM_ROUTES`), with the machine token
    /// and this client's version and surface, as [`Self::raw`] sends a request. `longest` replaces
    /// [`REQUEST_TIMEOUT`] for this request: a stream lasts minutes. `Ok`: the server answered 200
    /// with `text/event-stream`, and the body is read with `chunk()`. `Err(Some(status))`: any
    /// other answer; `Err(None)`: none.
    pub async fn open_stream(
        &self,
        path: &str,
        longest: Duration,
    ) -> Result<reqwest::Response, Option<u16>> {
        let mut req = self
            .http
            .get(format!("{}{}", self.base, path))
            .timeout(longest)
            .header(reqwest::header::ACCEPT, "text/event-stream")
            .header(VERSION_HEADER, api::THIS_VERSION);
        if let Some(t) = &self.token {
            req = req.bearer_auth(t);
        }
        if let Some(value) = api::surface_header_value(self.surface) {
            req = req.header(SURFACE_HEADER, value);
        }
        let resp = req.send().await.map_err(|_| None)?;
        let status = resp.status().as_u16();
        let events = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("text/event-stream"));
        if status == 200 && events {
            Ok(resp)
        } else {
            Err(Some(status))
        }
    }

    /// Sends a file's bytes to an upload link. Links carry their own permission, so no token
    /// is sent.
    pub async fn put_bytes(&self, url: &str, bytes: Vec<u8>) -> Result<(), String> {
        let resp = self
            .http
            .put(url)
            .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
            .body(bytes)
            .send()
            .await
            .map_err(|e| describe(&e))?;
        if resp.status().is_success() {
            Ok(())
        } else {
            Err(format!("the upload was answered {}", resp.status()))
        }
    }

    /// Reads a file from a download link.
    pub async fn get_bytes(&self, url: &str) -> Result<Vec<u8>, String> {
        let resp = self.http.get(url).send().await.map_err(|e| describe(&e))?;
        if !resp.status().is_success() {
            return Err(format!("the download was answered {}", resp.status()));
        }
        resp.bytes()
            .await
            .map(|b| b.to_vec())
            .map_err(|e| describe(&e))
    }

    async fn send<B: Serialize, T: DeserializeOwned>(
        &self,
        method: Method,
        url: &str,
        body: Option<&B>,
    ) -> Reply<T> {
        match self.send_bytes(method, url, body).await {
            Ok((status, bytes)) => sort(status, &bytes),
            Err(why) => Reply::NoAnswer(why),
        }
    }

    /// Sends one request; the answer's status and body, or why there was none.
    async fn send_bytes<B: Serialize>(
        &self,
        method: Method,
        url: &str,
        body: Option<&B>,
    ) -> Result<(u16, Vec<u8>), String> {
        let mut req = match method {
            Method::Get => self.http.get(url),
            Method::Put => self.http.put(url),
            Method::Post => self.http.post(url),
        }
        .header(VERSION_HEADER, api::THIS_VERSION);
        if let Some(t) = &self.token {
            req = req.bearer_auth(t);
        }
        // The browser never goes through the core; without the header the server counts the
        // call as the command's.
        if let Some(value) = api::surface_header_value(self.surface) {
            req = req.header(SURFACE_HEADER, value);
        }
        if let Some(b) = body {
            match serde_json::to_vec(b) {
                Ok(bytes) => {
                    req = req
                        .header(reqwest::header::CONTENT_TYPE, "application/json")
                        .body(bytes)
                }
                Err(e) => return Err(format!("request body: {e}")),
            }
        }
        let resp = req.send().await.map_err(|e| describe(&e))?;
        let status = resp.status().as_u16();
        let bytes = resp.bytes().await.map_err(|e| describe(&e))?;
        Ok((status, bytes.to_vec()))
    }
}

/// Sorts a status and body into a [`Reply`].
pub fn sort<T: DeserializeOwned>(status: u16, bytes: &[u8]) -> Reply<T> {
    let error = || {
        serde_json::from_slice::<ErrorBody>(bytes).unwrap_or_else(|_| ErrorBody {
            error: api::ErrorDetail {
                code: api::OpenWord::Unknown(format!("http_{status}")),
                message: String::from_utf8_lossy(bytes).chars().take(200).collect(),
            },
            current: None,
            team_copy: None,
            retry_after_ms: None,
        })
    };
    match status {
        200..=299 => match serde_json::from_slice(bytes) {
            Ok(answer) => Reply::Done { status, answer },
            Err(e) => Reply::NoAnswer(format!("an answer this version can't read: {e}")),
        },
        401 => Reply::SignedOut,
        403 => {
            let body = error();
            if body.error.code.known() == Some(rules::Code::NotMember) {
                Reply::NotMember(body)
            } else {
                Reply::Refused { status, body }
            }
        }
        426 => Reply::UpdateRequired(error()),
        _ if try_later(status) => Reply::NoAnswer(format!("the server answered {status}")),
        400..=499 => Reply::Refused {
            status,
            body: error(),
        },
        _ => Reply::NoAnswer(format!("the server answered {status}")),
    }
}

/// A status that says "not now": the server or something in front of it failed (5xx), gave up
/// waiting (408), or asks for fewer requests (425, 429). The same request is sent again later;
/// it is never settled as refused.
pub fn try_later(status: u16) -> bool {
    matches!(status, 408 | 425 | 429 | 500..=599)
}

fn describe(e: &reqwest::Error) -> String {
    use std::error::Error as _;
    let mut s = e.to_string();
    let mut src = e.source();
    while let Some(inner) = src {
        s.push_str(": ");
        s.push_str(&inner.to_string());
        src = inner.source();
    }
    s
}
