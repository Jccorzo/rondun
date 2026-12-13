//! Signing in again after the server refused this machine's id, against a real team server;
//! skipped unless one can be started.
//!
//! Set `AGENT_SYNC_TEST_SERVER_BIN` (the team server's program) and
//! `AGENT_SYNC_TEST_DATABASE_URL` (a scratch Postgres database it may migrate). The test starts
//! the server on a free port, with a fake GitHub that approves every device code at once, so no
//! person and no real GitHub take part.
//!
//! The machine signs in, then removes itself on the server (`machine_remove`, which a machine
//! may do to itself): its token is refused, and signing in with its id again is 409
//! `wrong_state`. `sign_in_here` then makes a new id in the store and signs in with it.

use api::MachineId;
use local_core::net::{NetConfig, Reply, Server, http_client};
use local_core::signin::{Shown, sign_in_here};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

struct Given {
    bin: String,
    database: String,
}

fn given() -> Option<Given> {
    Some(Given {
        bin: std::env::var("AGENT_SYNC_TEST_SERVER_BIN").ok()?,
        database: std::env::var("AGENT_SYNC_TEST_DATABASE_URL").ok()?,
    })
}

/// A fake GitHub: the device flow (every code is approved at once) and the user API.
async fn fake_github() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let next = Arc::new(AtomicU32::new(0));
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let next = next.clone();
            tokio::spawn(async move {
                let _ = answer_github(stream, &next).await;
            });
        }
    });
    url
}

/// Reads one HTTP/1.1 request: its first line and its body.
async fn read_request(stream: &mut TcpStream) -> std::io::Result<(String, String)> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let length = head
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse::<usize>().ok())?
        })
        .unwrap_or(0);
    while buf.len() < head_end + length {
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let first = head.lines().next().unwrap_or_default().to_owned();
    let body = String::from_utf8_lossy(&buf[head_end..]).into_owned();
    Ok((first, body))
}

async fn answer_github(mut stream: TcpStream, next: &AtomicU32) -> std::io::Result<()> {
    let (first, _body) = read_request(&mut stream).await?;
    let path = first.split(' ').nth(1).unwrap_or_default();
    let n = next.fetch_add(1, Ordering::SeqCst);
    let json = if path.starts_with("/login/device/code") {
        serde_json::json!({
            "device_code": format!("device-{n}"),
            "user_code": format!("WDJB-{n:04}"),
            "verification_uri": "https://github.test/login/device",
            "expires_in": 899,
            "interval": 1,
        })
    } else if path.starts_with("/login/oauth/access_token") {
        serde_json::json!({"access_token": format!("gho_{n}"), "token_type": "bearer"})
    } else if path.starts_with("/user") {
        serde_json::json!({"id": 4242, "login": "ana", "name": "Ana"})
    } else {
        serde_json::json!({"message": "Not Found"})
    };
    let body = json.to_string();
    let status = if json.get("message").is_some() {
        "404 Not Found"
    } else {
        "200 OK"
    };
    let reply = format!(
        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(reply.as_bytes()).await?;
    stream.shutdown().await
}

/// The server, stopped when dropped.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// 32 bytes in standard base64, from two fresh UUIDs.
fn random_key() -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut bytes = Vec::new();
    bytes.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    bytes.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    let mut out = String::new();
    for c in bytes.chunks(3) {
        let n = (u32::from(c[0]) << 16)
            | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
            | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= c.len() {
                out.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

async fn start_server(g: &Given, github: &str, folder: &std::path::Path) -> (Running, String) {
    let port = free_port();
    let url = format!("http://127.0.0.1:{port}");
    let child = Command::new(&g.bin)
        .env("PORT", port.to_string())
        .env("DATABASE_URL", &g.database)
        .env("AGENT_SYNC_PUBLIC_URL", &url)
        .env("AGENT_SYNC_SECURE_COOKIES", "false")
        .env("AGENT_SYNC_COOKIE_KEY", random_key())
        .env("AGENT_SYNC_GITHUB_APP_ID", "1")
        .env("AGENT_SYNC_GITHUB_CLIENT_ID", "test")
        .env("AGENT_SYNC_GITHUB_CLIENT_SECRET", "test-secret")
        .env("AGENT_SYNC_GITHUB_URL", github)
        .env("AGENT_SYNC_GITHUB_API_URL", github)
        .env("AGENT_SYNC_CHECKPOINT_FOLDER", folder)
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("the server program starts");
    let running = Running(child);
    let http = http_client(&NetConfig::default()).unwrap();
    // It migrates the database first; on a busy machine that takes a while.
    let mut last = String::new();
    for _ in 0..900 {
        match http.get(format!("{url}/v0/version")).send().await {
            Ok(r) if r.status().is_success() => return (running, url),
            Ok(r) => last = r.status().to_string(),
            Err(e) => last = e.to_string(),
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the server didn't answer at {url}: {last}");
}

#[tokio::test]
async fn a_machine_refused_by_the_real_server_signs_in_as_a_new_one() {
    let Some(g) = given() else {
        eprintln!(
            "skipped: AGENT_SYNC_TEST_SERVER_BIN and AGENT_SYNC_TEST_DATABASE_URL are not set"
        );
        return;
    };
    let dir = std::env::temp_dir().join(format!("as-real-sign-in-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(dir.join("bucket")).unwrap();
    let github = fake_github().await;
    let (_server, url) = start_server(&g, &github, &dir.join("bucket")).await;
    let http = http_client(&NetConfig::default()).unwrap();
    let anonymous = Server::new(http.clone(), &url, None);
    let store = dir.join("local.db");

    // The first sign-in.
    let mut codes = 0;
    let (first, token) = sign_in_here(&anonymous, &store, "mac", Duration::from_millis(500), |s| {
        if let Shown::Code(_) = s {
            codes += 1;
        }
    })
    .await
    .expect("the first sign-in");
    assert_eq!(codes, 1);
    assert_eq!(token.person.name, "Ana");

    // The machine removes itself on the server. A machine may remove itself in any team's path.
    let signed_in = Server::new(http.clone(), &url, Some(token.token.clone()));
    let team = uuid::Uuid::new_v4().to_string();
    let removed: Reply<api::requests::One<api::views::MachineView>> = signed_in
        .route::<(), _>("machine_remove", &[&team, first.as_str()], None, None)
        .await;
    assert!(matches!(removed, Reply::Done { .. }), "{removed:?}");
    let refused: Reply<api::requests::Board> = signed_in
        .route::<(), _>("board", &[&team, &team], None, None)
        .await;
    assert!(matches!(refused, Reply::SignedOut), "{refused:?}");

    // Signing in again: the old id is refused for good, a new one signs in.
    let mut renewed = None;
    let (second, token) =
        sign_in_here(&anonymous, &store, "mac", Duration::from_millis(500), |s| {
            if let Shown::NewMachine { old, new } = s {
                renewed = Some((old.clone(), new.clone()));
            }
        })
        .await
        .expect("signing in as a new machine");
    assert_ne!(second, first);
    assert_eq!(renewed, Some((first.clone(), second.clone())));
    let kept = store::Store::open(&store)
        .unwrap()
        .machine_id(local_core::daemon::system_now())
        .unwrap();
    assert_eq!(MachineId::new(kept), second);

    // The new token is good: a team it isn't in is 403 or 404, not 401.
    let signed_in = Server::new(http, &url, Some(token.token));
    let reply: Reply<api::requests::Board> = signed_in
        .route::<(), _>("board", &[&team, &team], None, None)
        .await;
    assert!(
        matches!(reply, Reply::Refused { .. } | Reply::NotMember(_)),
        "{reply:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
