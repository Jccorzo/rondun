//! The HTTPS client: the system's check plus `SSL_CERT_FILE`'s roots, and a proxy that tunnels
//! HTTPS, as in a cloud sandbox whose proxy uses its own certificate (05, 4.4).

use api::views::VersionView;
use local_core::net::{NetConfig, ProxyConfig, Reply, Server, Surface, http_client, sort};
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// A certificate authority and a server certificate for `localhost` it signed.
struct Pki {
    ca_pem: String,
    server_chain: Vec<rustls::pki_types::CertificateDer<'static>>,
    server_key: rustls::pki_types::PrivateKeyDer<'static>,
}

/// Year, month and day of a Unix day number (Howard Hinnant's civil_from_days).
fn ymd(days: i64) -> (i32, u8, u8) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u8;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u8;
    let y = (yoe + era * 400 + i64::from(m <= 2)) as i32;
    (y, m, d)
}

fn pki() -> Pki {
    use rcgen::*;
    let today = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
        / 86_400;
    let (y0, m0, d0) = ymd(today - 1);
    let (y1, m1, d1) = ymd(today + 30);
    let dates = |p: &mut CertificateParams| {
        p.not_before = date_time_ymd(y0, m0, d0);
        p.not_after = date_time_ymd(y1, m1, d1);
    };

    let ca_key = KeyPair::generate().unwrap();
    let mut ca = CertificateParams::new(Vec::<String>::new()).unwrap();
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    ca.distinguished_name
        .push(DnType::CommonName, "rondun test proxy CA");
    dates(&mut ca);
    let ca = CertifiedIssuer::self_signed(ca, ca_key).unwrap();

    let key = KeyPair::generate().unwrap();
    let mut leaf = CertificateParams::new(vec!["localhost".to_owned()]).unwrap();
    leaf.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    leaf.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    dates(&mut leaf);
    let cert = leaf.signed_by(&key, &ca).unwrap();
    Pki {
        ca_pem: ca.pem(),
        server_chain: vec![cert.der().clone(), ca.der().clone()],
        server_key: rustls::pki_types::PrivateKeyDer::Pkcs8(key.serialize_der().into()),
    }
}

/// An HTTPS server for `localhost` that answers every request with the version.
async fn https_server(pki: &Pki) -> SocketAddr {
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(pki.server_chain.clone(), pki.server_key.clone_key())
        .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = listener.accept().await else {
                continue;
            };
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let Ok(mut tls) = acceptor.accept(tcp).await else {
                    return;
                };
                let _ = read_head(&mut tls).await;
                let body = serde_json::to_vec(&VersionView {
                    server_version: api::Version::this(),
                    minimum_client_version: api::Version::new(0, 1, 0),
                })
                .unwrap();
                let head = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                let _ = tls.write_all(head.as_bytes()).await;
                let _ = tls.write_all(&body).await;
                let _ = tls.shutdown().await;
            });
        }
    });
    addr
}

async fn read_head<S: AsyncReadExt + Unpin>(s: &mut S) -> std::io::Result<String> {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if s.read(&mut byte).await? == 0 {
            break;
        }
        head.push(byte[0]);
    }
    Ok(String::from_utf8_lossy(&head).into_owned())
}

/// A proxy that tunnels `CONNECT` requests, and counts them.
async fn connect_proxy() -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let count = Arc::new(AtomicUsize::new(0));
    let c = count.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut client, _)) = listener.accept().await else {
                continue;
            };
            let c = c.clone();
            tokio::spawn(async move {
                let head = read_head(&mut client).await.unwrap_or_default();
                let Some(target) = head
                    .strip_prefix("CONNECT ")
                    .and_then(|r| r.split(' ').next())
                else {
                    let _ = client.write_all(b"HTTP/1.1 405 No\r\n\r\n").await;
                    return;
                };
                c.fetch_add(1, Ordering::SeqCst);
                let Ok(mut upstream) = TcpStream::connect(target).await else {
                    let _ = client.write_all(b"HTTP/1.1 502 No\r\n\r\n").await;
                    return;
                };
                let _ = client
                    .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
                    .await;
                let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
            });
        }
    });
    (url, count)
}

async fn version(config: &NetConfig, base: &str) -> Reply<VersionView> {
    let server = Server::new(http_client(config).unwrap(), base, None);
    server.route::<(), _>("version", &[], None, None).await
}

#[tokio::test]
async fn extra_roots_are_trusted_beside_the_systems() {
    let pki = pki();
    let addr = https_server(&pki).await;
    let base = format!("https://localhost:{}", addr.port());

    let plain = version(&NetConfig::default(), &base).await;
    assert!(
        matches!(plain, Reply::NoAnswer(_)),
        "an unknown authority is refused: {plain:?}"
    );

    let with_root = NetConfig {
        extra_roots_pem: Some(pki.ca_pem.clone().into_bytes()),
        proxy: None,
    };
    let reply = version(&with_root, &base).await;
    assert!(
        matches!(reply, Reply::Done { status: 200, .. }),
        "{reply:?}"
    );
}

#[tokio::test]
async fn https_goes_through_a_proxy_with_its_own_certificate_unless_no_proxy_names_the_host() {
    let pki = pki();
    let addr = https_server(&pki).await;
    let base = format!("https://localhost:{}", addr.port());
    let (proxy, tunnels) = connect_proxy().await;

    let through = NetConfig {
        extra_roots_pem: Some(pki.ca_pem.clone().into_bytes()),
        proxy: Some(ProxyConfig {
            url: proxy.clone(),
            no_proxy: None,
        }),
    };
    let reply = version(&through, &base).await;
    assert!(
        matches!(reply, Reply::Done { status: 200, .. }),
        "{reply:?}"
    );
    assert_eq!(tunnels.load(Ordering::SeqCst), 1);

    let direct = NetConfig {
        proxy: Some(ProxyConfig {
            url: proxy,
            no_proxy: Some("localhost".to_owned()),
        }),
        ..through
    };
    let reply = version(&direct, &base).await;
    assert!(
        matches!(reply, Reply::Done { status: 200, .. }),
        "{reply:?}"
    );
    assert_eq!(tunnels.load(Ordering::SeqCst), 1, "NO_PROXY went direct");
}

#[tokio::test]
async fn a_server_that_is_down_is_no_answer() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    assert!(matches!(
        version(&NetConfig::default(), &base).await,
        Reply::NoAnswer(_)
    ));
}

#[tokio::test]
async fn the_version_and_surface_headers_are_sent() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen = tokio::spawn(async move {
        let (mut s, _) = listener.accept().await.unwrap();
        let head = read_head(&mut s).await.unwrap();
        let _ = s
            .write_all(b"HTTP/1.1 500 x\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
            .await;
        head.to_ascii_lowercase()
    });
    let server = Server::new(
        http_client(&NetConfig::default()).unwrap(),
        &base,
        Some("asm_test".into()),
    )
    .for_surface(Surface::Agent);
    let reply: Reply<VersionView> = server.route::<(), _>("version", &[], None, None).await;
    assert!(matches!(reply, Reply::NoAnswer(_)));
    let head = seen.await.unwrap();
    assert!(head.contains(&format!("rondun-version: {}", api::THIS_VERSION)));
    assert!(head.contains("authorization: bearer asm_test"));
    assert!(head.contains("rondun-surface: agent"));
}

/// The head of the one request `server` sends to `version`.
async fn head_of_one_request(make: impl FnOnce(&str) -> Server) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen = tokio::spawn(async move {
        let (mut s, _) = listener.accept().await.unwrap();
        let head = read_head(&mut s).await.unwrap();
        let _ = s
            .write_all(b"HTTP/1.1 500 x\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
            .await;
        head.to_ascii_lowercase()
    });
    let reply: Reply<VersionView> = make(&base).route::<(), _>("version", &[], None, None).await;
    assert!(matches!(reply, Reply::NoAnswer(_)));
    seen.await.unwrap()
}

#[tokio::test]
async fn a_cloud_client_sends_its_key_only_when_it_holds_one_and_always_as_an_agent() {
    let head =
        head_of_one_request(|base| Server::for_cloud(base, Some("asc_test".into())).unwrap()).await;
    assert!(head.contains("authorization: bearer asc_test"), "{head}");
    assert!(head.contains("rondun-surface: agent"), "{head}");
    // The cloud's proxy adds the key: the client sends no header of its own, not even an empty
    // one.
    for key in [None, Some(String::new()), Some("  ".into())] {
        let head = head_of_one_request(|base| Server::for_cloud(base, key).unwrap()).await;
        assert!(!head.contains("authorization"), "{head}");
        assert!(head.contains("rondun-surface: agent"), "{head}");
    }
}

#[test]
fn answers_are_sorted_once() {
    let err = |code: &str| format!(r#"{{"error":{{"code":"{code}","message":"m"}}}}"#).into_bytes();
    assert!(matches!(
        sort::<serde_json::Value>(200, b"{}"),
        Reply::Done { status: 200, .. }
    ));
    assert!(matches!(
        sort::<serde_json::Value>(200, b"not json"),
        Reply::NoAnswer(_)
    ));
    assert!(matches!(
        sort::<serde_json::Value>(401, &err("signed_out")),
        Reply::SignedOut
    ));
    assert!(matches!(
        sort::<serde_json::Value>(403, &err("not_member")),
        Reply::NotMember(_)
    ));
    assert!(matches!(
        sort::<serde_json::Value>(403, &err("not_allowed")),
        Reply::Refused { status: 403, .. }
    ));
    assert!(matches!(
        sort::<serde_json::Value>(426, &err("update_required")),
        Reply::UpdateRequired(_)
    ));
    match sort::<serde_json::Value>(409, &err("item_taken")) {
        Reply::Refused { status, body } => {
            assert_eq!(status, 409);
            assert_eq!(body.error.code.known(), Some(rules::Code::ItemTaken));
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        sort::<serde_json::Value>(502, b"<html>"),
        Reply::NoAnswer(_)
    ));
    // "Not now" is not a refusal: the request is sent again, with or without a body the
    // client can read.
    for status in [408, 425, 429] {
        for body in [b"<html>".to_vec(), err("too_many")] {
            assert!(
                matches!(sort::<serde_json::Value>(status, &body), Reply::NoAnswer(_)),
                "{status}"
            );
        }
    }
    assert!(matches!(
        sort::<serde_json::Value>(418, b"<html>"),
        Reply::Refused { status: 418, .. }
    ));
}
